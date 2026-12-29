use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};

use crate::{
    Epoch, Error, PieceIndex, PieceKey, PieceSlot, PlayId, Result, Salt, TransportKey,
    MAX_ID_BYTES, MAX_PIECE_BYTES, PROTOCOL_VERSION, SALT_BYTES, SUBCHUNK_BYTES, TAG_BYTES,
};

const SEALED_SUBCHUNK_BYTES: usize = SUBCHUNK_BYTES + TAG_BYTES;
const MAX_HEADER_BYTES: usize = 1 + 2 + MAX_ID_BYTES + 8 + 4 + SALT_BYTES + 8;

/// The unencrypted front of a sealed piece. Every byte of it is authenticated,
/// so `expires_at` (unix seconds) is advisory only: the engine checks it, the
/// server cannot recall a delivered key.
///
/// Wire: `version u8 | play_id_len u16 | play_id | epoch u64 | piece u32 |
/// salt [16] | expires_at u64`, all big-endian, then the sub-chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    pub slot: PieceSlot<'a>,
    pub salt: Salt,
    pub expires_at: u64,
}

impl Header<'_> {
    fn encode(&self, protocol: u8) -> Vec<u8> {
        let id = self.slot.play_id.as_bytes();
        let mut out = vec![protocol];
        out.extend_from_slice(&u16::try_from(id.len()).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(id);
        out.extend_from_slice(&self.slot.epoch.0.to_be_bytes());
        out.extend_from_slice(&self.slot.piece.0.to_be_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        out
    }
}

fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    if bytes.len() < len {
        return Err(Error::Malformed);
    }
    let (head, rest) = bytes.split_at(len);
    *bytes = rest;
    Ok(head)
}

fn take_array<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    <[u8; N]>::try_from(take(bytes, N)?).map_err(|_| Error::Malformed)
}

fn cipher(key: &PieceKey) -> Result<Aes256Gcm> {
    Aes256Gcm::new_from_slice(key.as_bytes()).map_err(|_| Error::BadKey)
}

/// A sub-chunk's nonce is its index as a 96-bit big-endian counter. That is
/// safe because every response has a fresh salt and so a fresh key.
fn nonce(index: u32) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[8..].copy_from_slice(&index.to_be_bytes());
    bytes
}

fn aad(header: &[u8], index: u32, last: bool) -> Vec<u8> {
    let mut aad = header.to_vec();
    aad.extend_from_slice(&index.to_be_bytes());
    aad.push(u8::from(last));
    aad
}

/// Seals a piece of a known length one sub-chunk at a time, so it can be sent
/// while the rest is still being read. An empty plaintext seals as one empty
/// sub-chunk, so every piece has a last sub-chunk to authenticate.
pub struct PieceSealer {
    cipher: Aes256Gcm,
    header_bytes: Vec<u8>,
    plaintext_len: usize,
    count: u32,
    next: u32,
}

impl PieceSealer {
    pub fn new(header: &Header<'_>, key: &PieceKey, plaintext_len: usize) -> Result<Self> {
        Self::new_for(PROTOCOL_VERSION, header, key, plaintext_len)
    }

    pub fn new_for(
        protocol: u8,
        header: &Header<'_>,
        key: &PieceKey,
        plaintext_len: usize,
    ) -> Result<Self> {
        crate::label(protocol)?;
        if plaintext_len > MAX_PIECE_BYTES {
            return Err(Error::TooLarge);
        }
        let count = plaintext_len.div_ceil(SUBCHUNK_BYTES).max(1);
        Ok(Self {
            cipher: cipher(key)?,
            header_bytes: header.encode(protocol),
            plaintext_len,
            count: u32::try_from(count).map_err(|_| Error::TooLarge)?,
            next: 0,
        })
    }

    /// The front of the piece. The sealed sub-chunks follow it in order.
    pub fn header_bytes(&self) -> &[u8] {
        &self.header_bytes
    }

    pub fn sealed_len(&self) -> usize {
        self.header_bytes.len() + self.plaintext_len + self.count as usize * TAG_BYTES
    }

    /// How much plaintext the next sub-chunk takes, or `None` after the last.
    pub fn next_len(&self) -> Option<usize> {
        let start = self.next as usize * SUBCHUNK_BYTES;
        (self.next < self.count).then(|| (self.plaintext_len - start).min(SUBCHUNK_BYTES))
    }

    pub fn seal_next(&mut self, msg: &[u8]) -> Result<Vec<u8>> {
        if self.next_len() != Some(msg.len()) {
            return Err(Error::OutOfRange);
        }
        let aad = aad(&self.header_bytes, self.next, self.next + 1 == self.count);
        let sealed = self
            .cipher
            .encrypt(&Nonce::from(nonce(self.next)), Payload { msg, aad: &aad })
            .map_err(|_| Error::Auth)?;
        self.next += 1;
        Ok(sealed)
    }
}

pub fn seal_piece(header: &Header<'_>, key: &PieceKey, plaintext: &[u8]) -> Result<Vec<u8>> {
    seal_piece_for(PROTOCOL_VERSION, header, key, plaintext)
}

pub fn seal_piece_for(
    protocol: u8,
    header: &Header<'_>,
    key: &PieceKey,
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let mut sealer = PieceSealer::new_for(protocol, header, key, plaintext.len())?;
    let mut out = Vec::with_capacity(sealer.sealed_len());
    out.extend_from_slice(sealer.header_bytes());
    let mut rest = plaintext;
    while let Some(len) = sealer.next_len() {
        let (msg, after) = rest.split_at(len);
        out.extend_from_slice(&sealer.seal_next(msg)?);
        rest = after;
    }
    Ok(out)
}

/// A sealed piece split into its header and sub-chunks, ready to open one
/// sub-chunk at a time. Opening checks only the sub-chunk asked for, so a
/// piece is complete once every index below [`Self::subchunk_count`] opened.
pub struct SealedPiece<'a> {
    header: Header<'a>,
    header_bytes: &'a [u8],
    body: &'a [u8],
    count: u32,
    whole: bool,
}

impl<'a> SealedPiece<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let piece = Self::split(bytes, true)?;
        let count = piece.body.len().div_ceil(SEALED_SUBCHUNK_BYTES);
        let last_len = piece.body.len() - count.saturating_sub(1) * SEALED_SUBCHUNK_BYTES;
        if count == 0 || last_len < TAG_BYTES {
            return Err(Error::Malformed);
        }
        Ok(piece)
    }

    /// The front of a piece that is still arriving, or `None` until its header is sure to be there.
    /// It leaves the newest sub-chunk out, because only what follows shows whether that is the last.
    pub fn parse_arriving(bytes: &'a [u8]) -> Result<Option<Self>> {
        if bytes.len() < MAX_HEADER_BYTES {
            return Ok(None);
        }
        Self::split(bytes, false).map(Some)
    }

    fn split(bytes: &'a [u8], whole: bool) -> Result<Self> {
        let mut rest = bytes;
        let [version] = take_array(&mut rest)?;
        if version != PROTOCOL_VERSION {
            return Err(Error::UnsupportedVersion);
        }
        let id_len = usize::from(u16::from_be_bytes(take_array(&mut rest)?));
        let play_id = PlayId::new(take(&mut rest, id_len)?).map_err(|_| Error::Malformed)?;
        let epoch = Epoch(u64::from_be_bytes(take_array(&mut rest)?));
        let piece = PieceIndex(u32::from_be_bytes(take_array(&mut rest)?));
        let salt = take_array::<SALT_BYTES>(&mut rest)?;
        let expires_at = u64::from_be_bytes(take_array(&mut rest)?);
        let (header_bytes, body) = bytes.split_at(bytes.len() - rest.len());

        if body.len() > MAX_PIECE_BYTES.div_ceil(SUBCHUNK_BYTES) * SEALED_SUBCHUNK_BYTES {
            return Err(Error::TooLarge);
        }
        let count = if whole {
            body.len().div_ceil(SEALED_SUBCHUNK_BYTES)
        } else {
            body.len().saturating_sub(1) / SEALED_SUBCHUNK_BYTES
        };
        Ok(Self {
            header: Header {
                slot: PieceSlot {
                    play_id,
                    epoch,
                    piece,
                },
                salt,
                expires_at,
            },
            header_bytes,
            body,
            count: u32::try_from(count).map_err(|_| Error::TooLarge)?,
            whole,
        })
    }

    pub fn header(&self) -> &Header<'a> {
        &self.header
    }

    pub fn subchunk_count(&self) -> u32 {
        self.count
    }

    /// The piece key for the piece the caller asked for. It refuses a header
    /// naming any other play, epoch or piece before deriving anything.
    pub fn key_for(&self, transport: &TransportKey, expected: &PieceSlot<'_>) -> Result<PieceKey> {
        if self.header.slot != *expected {
            return Err(Error::WrongPiece);
        }
        PieceKey::derive(transport, expected, &self.header.salt)
    }

    pub fn open_subchunk(&self, key: &PieceKey, index: u32) -> Result<Vec<u8>> {
        if index >= self.count {
            return Err(Error::OutOfRange);
        }
        let start = usize::try_from(index).map_err(|_| Error::OutOfRange)? * SEALED_SUBCHUNK_BYTES;
        let msg = &self.body[start..self.body.len().min(start + SEALED_SUBCHUNK_BYTES)];
        let last = self.whole && index + 1 == self.count;
        let aad = aad(self.header_bytes, index, last);
        cipher(key)?
            .decrypt(&Nonce::from(nonce(index)), Payload { msg, aad: &aad })
            .map_err(|_| Error::Auth)
    }
}

pub fn open_piece(sealed: &[u8], key: &PieceKey) -> Result<Vec<u8>> {
    let piece = SealedPiece::parse(sealed)?;
    let mut out = Vec::new();
    for index in 0..piece.subchunk_count() {
        out.extend_from_slice(&piece.open_subchunk(key, index)?);
    }
    Ok(out)
}
