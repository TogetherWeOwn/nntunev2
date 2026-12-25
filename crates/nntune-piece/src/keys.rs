use hkdf::Hkdf;
use p256::{ecdh::diffie_hellman, NonZeroScalar};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{lp, Epoch, Error, PieceSlot, PlayId, Result, Salt, TrackId, PROTOCOL_VERSION};

/// An uncompressed SEC1 P-256 point (65 bytes, the form WebCrypto exports) that
/// is on the curve and not the identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey([u8; 65]);

impl PublicKey {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let key = <[u8; 65]>::try_from(bytes).map_err(|_| Error::BadKey)?;
        p256::PublicKey::from_sec1_bytes(&key).map_err(|_| Error::BadKey)?;
        Ok(Self(key))
    }

    /// The public key for a 32-byte big-endian secret scalar.
    pub fn from_secret(secret: &[u8; 32]) -> Result<Self> {
        let point = p256::PublicKey::from_secret_scalar(&scalar(secret)?).to_sec1_bytes();
        Self::parse(&point)
    }

    pub fn as_bytes(&self) -> &[u8; 65] {
        &self.0
    }
}

fn scalar(secret: &[u8; 32]) -> Result<NonZeroScalar> {
    NonZeroScalar::from_repr((*secret).into())
        .into_option()
        .ok_or(Error::BadKey)
}

pub struct SharedSecret(Zeroizing<[u8; 32]>);

impl SharedSecret {
    /// For a caller that ran the ECDH itself, such as through WebCrypto.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// P-256 ECDH of our secret scalar with the peer's validated public key.
    pub fn agree(own_secret: &[u8; 32], peer: &PublicKey) -> Result<Self> {
        let peer = p256::PublicKey::from_sec1_bytes(&peer.0).map_err(|_| Error::BadKey)?;
        let shared = diffie_hellman(scalar(own_secret)?, peer.as_affine());
        let mut out = Zeroizing::new([0; 32]);
        out.copy_from_slice(shared.raw_secret_bytes());
        Ok(Self(out))
    }
}

/// What a play's transport key is bound to.
pub struct Agreement<'a> {
    pub play_id: PlayId<'a>,
    pub epoch: Epoch,
    pub track_id: TrackId<'a>,
    pub client_pub: &'a PublicKey,
    pub server_pub: &'a PublicKey,
}

fn hkdf_32(salt: &[u8], ikm: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut out = Zeroizing::new([0; 32]);
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut *out)
        .map_err(|_| Error::Kdf)?;
    Ok(out)
}

/// The per-play key. The server keeps it for the play and the engine holds it
/// in its own memory; neither sends it.
pub struct TransportKey(Zeroizing<[u8; 32]>);

impl TransportKey {
    /// For a caller restoring a stored key.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub fn derive(shared: &SharedSecret, binding: &Agreement<'_>) -> Result<Self> {
        Self::derive_for(PROTOCOL_VERSION, shared, binding)
    }

    pub fn derive_for(
        protocol: u8,
        shared: &SharedSecret,
        binding: &Agreement<'_>,
    ) -> Result<Self> {
        let mut info = crate::label(protocol)?.to_vec();
        lp(&mut info, &binding.epoch.0.to_be_bytes());
        lp(&mut info, binding.track_id.0);
        lp(&mut info, &binding.client_pub.0);
        lp(&mut info, &binding.server_pub.0);
        hkdf_32(binding.play_id.as_bytes(), &*shared.0, &info).map(Self)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// The AES-256-GCM key for one response. A fresh salt per response makes it a
/// fresh key, which is what lets sub-chunk nonces be plain counters.
pub struct PieceKey(Zeroizing<[u8; 32]>);

impl PieceKey {
    /// For a caller holding a derived key, such as Stream sealing with the
    /// key its Durable Object derived.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub fn derive(transport: &TransportKey, slot: &PieceSlot<'_>, salt: &Salt) -> Result<Self> {
        Self::derive_for(PROTOCOL_VERSION, transport, slot, salt)
    }

    pub fn derive_for(
        protocol: u8,
        transport: &TransportKey,
        slot: &PieceSlot<'_>,
        salt: &Salt,
    ) -> Result<Self> {
        let mut info = crate::label(protocol)?.to_vec();
        lp(&mut info, slot.play_id.as_bytes());
        lp(&mut info, &slot.epoch.0.to_be_bytes());
        lp(&mut info, &slot.piece.0.to_be_bytes());
        hkdf_32(salt, &*transport.0, &info).map(Self)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}
