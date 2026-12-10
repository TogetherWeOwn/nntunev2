//! The piece protocol shared by the stream Worker (which seals pieces) and the
//! browser engine (which opens them). Every secret and random input comes in as
//! bytes, so the same inputs give the same bytes on native and `wasm32`.
//!
//! `vectors.json` next to `Cargo.toml` holds the shared test vectors. Any crate
//! implementing or consuming the protocol should check itself against it with
//! `include_str!("../../nntune-piece/vectors.json")`.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod geometry;
mod keys;
mod seal;

pub use geometry::PieceGeometry;
pub use keys::{Agreement, PieceKey, PublicKey, SharedSecret, TransportKey};
pub use seal::{open_piece, seal_piece, Header, SealedPiece};

pub const PROTOCOL_VERSION: u8 = 1;
pub const PIECE_MS: u64 = 10_000;
pub const SUBCHUNK_BYTES: usize = 16 * 1024;
pub const TAG_BYTES: usize = 16;
pub const SALT_BYTES: usize = 16;
pub const HKDF_INFO_LABEL: &[u8] = b"nntune-piece-v1";
/// Longest play or track id, matching the stream ledger's key field rule.
pub const MAX_ID_BYTES: usize = 512;
/// Largest plaintext one sealed piece may carry.
pub const MAX_PIECE_BYTES: usize = 64 << 20;

pub type Salt = [u8; SALT_BYTES];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    BadId,
    BadKey,
    BadGeometry,
    Kdf,
    TooLarge,
    Malformed,
    UnsupportedVersion,
    /// The header names a different play, epoch or piece than the one expected.
    WrongPiece,
    OutOfRange,
    /// A sub-chunk failed authentication: wrong key, edited, truncated or moved.
    Auth,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "piece protocol error: {self:?}")
    }
}

impl core::error::Error for Error {}

pub type Result<T> = core::result::Result<T, Error>;

fn id(bytes: &[u8]) -> Result<&[u8]> {
    if (1..=MAX_ID_BYTES).contains(&bytes.len()) {
        Ok(bytes)
    } else {
        Err(Error::BadId)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayId<'a>(&'a [u8]);

impl<'a> PlayId<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self> {
        id(bytes).map(Self)
    }

    pub fn as_bytes(&self) -> &'a [u8] {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackId<'a>(&'a [u8]);

impl<'a> TrackId<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self> {
        id(bytes).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Epoch(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceIndex(pub u32);

/// Which piece of which play and lease epoch. It keys the piece and is bound
/// into every sealed header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceSlot<'a> {
    pub play_id: PlayId<'a>,
    pub epoch: Epoch,
    pub piece: PieceIndex,
}

/// Length prefix: u32 big-endian length, then the bytes.
fn lp(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(bytes);
}
