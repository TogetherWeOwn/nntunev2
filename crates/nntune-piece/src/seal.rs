use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};

use crate::{
    Epoch, Error, PieceIndex, PieceKey, PieceSlot, PlayId, Result, Salt, TransportKey,
    MAX_ID_BYTES, MAX_PIECE_BYTES, PROTOCOL_VERSION, SALT_BYTES, SUBCHUNK_BYTES, TAG_BYTES,
};

pub const SEALED_SUBCHUNK_BYTES: usize = SUBCHUNK_BYTES + TAG_BYTES;
const HEADER_TAIL_BYTES: usize = 8 + 4 + SALT_BYTES + 8;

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

impl<'a> Header<'a> {
    fn encode(&self) -> Vec<u8> {
        let id = self.slot.play_id.as_bytes();
        let mut out = Vec::with_capacity(3 + id.len() + HEADER_TAIL_BYTES);
        out.push(PROTOCOL_VERSION);
        out.extend_from_slice(&u16::try_from(id.len()).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(id);
        out.extend_from_slice(&self.slot.epoch.0.to_be_bytes());
        out.extend_from_slice(&self.slot.piece.0.to_be_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        out
    }

    pub fn parse_prefix(bytes: &'a [u8]) -> Result<Option<(Self, usize)>> {
        let Some(&version) = bytes.first() else {
            return Ok(None);
        };
        if version != PROTOCOL_VERSION {
            return Err(Error::UnsupportedVersion);
        }
        if bytes.len() < 3 {
            return Ok(None);
        }
        let id_len = usize::from(u16::from_be_bytes([bytes[1], bytes[2]]));
        if id_len == 0 || id_len > MAX_ID_BYTES {
            return Err(Error::Malformed);
        }
        let header_len = 3 + id_len + HEADER_TAIL_BYTES;
        if bytes.len() < header_len {
            return Ok(None);
        }
        let mut rest = &bytes[3..header_len];
        let play_id = PlayId::new(take(&mut rest, id_len)?).map_err(|_| Error::Malformed)?;
        let epoch = Epoch(u64::from_be_bytes(take_array(&mut rest)?));
        let piece = PieceIndex(u32::from_be_bytes(take_array(&mut rest)?));
        let salt = take_array::<SALT_BYTES>(&mut rest)?;
        let expires_at = u64::from_be_bytes(take_array(&mut rest)?);
        Ok(Some((
            Header {
                slot: PieceSlot {
                    play_id,
                    epoch,
                    piece,
                },
                salt,
                expires_at,
            },
            header_len,
        )))
    }

    pub fn key_for(&self, transport: &TransportKey, expected: &PieceSlot<'_>) -> Result<PieceKey> {
        if self.slot != *expected {
            return Err(Error::WrongPiece);
        }
        PieceKey::derive(transport, expected, &self.salt)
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
    let mut aad = Vec::with_capacity(header.len() + 5);
    aad.extend_from_slice(header);
    aad.extend_from_slice(&index.to_be_bytes());
    aad.push(u8::from(last));
    aad
}

pub fn max_sealed_body_bytes() -> usize {
    MAX_PIECE_BYTES.div_ceil(SUBCHUNK_BYTES) * SEALED_SUBCHUNK_BYTES
}

pub struct PieceSealer {
    cipher: Aes256Gcm,
    header_bytes: Vec<u8>,
    plaintext_len: u64,
    plaintext_written: u64,
    total_subchunks: u32,
    next_index: u32,
    pending: Vec<u8>,
    header_emitted: bool,
}

impl PieceSealer {
    pub fn new(header: &Header<'_>, key: &PieceKey, plaintext_len: u64) -> Result<Self> {
        let len = usize::try_from(plaintext_len).map_err(|_| Error::TooLarge)?;
        if len > MAX_PIECE_BYTES {
            return Err(Error::TooLarge);
        }
        let count = len.div_ceil(SUBCHUNK_BYTES).max(1);
        let total_subchunks = u32::try_from(count).map_err(|_| Error::TooLarge)?;
        Ok(Self {
            cipher: cipher(key)?,
            header_bytes: header.encode(),
            plaintext_len,
            plaintext_written: 0,
            total_subchunks,
            next_index: 0,
            pending: Vec::with_capacity(SUBCHUNK_BYTES),
            header_emitted: false,
        })
    }

    pub fn sealed_len(&self) -> u64 {
        self.header_bytes.len() as u64
            + self.plaintext_len
            + u64::from(self.total_subchunks) * TAG_BYTES as u64
    }

    fn emit_header(&mut self, out: &mut Vec<u8>) {
        if !self.header_emitted {
            out.extend_from_slice(&self.header_bytes);
            self.header_emitted = true;
        }
    }

    fn seal_block(&mut self, msg: &[u8], out: &mut Vec<u8>) -> Result<()> {
        if self.next_index >= self.total_subchunks {
            return Err(Error::TooLarge);
        }
        let index = self.next_index;
        let last = index + 1 == self.total_subchunks;
        let aad = aad(&self.header_bytes, index, last);
        let sealed = self
            .cipher
            .encrypt(&Nonce::from(nonce(index)), Payload { msg, aad: &aad })
            .map_err(|_| Error::Auth)?;
        out.extend_from_slice(&sealed);
        self.next_index += 1;
        Ok(())
    }

    pub fn push(&mut self, mut input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let next_written = self
            .plaintext_written
            .checked_add(input.len() as u64)
            .ok_or(Error::TooLarge)?;
        if next_written > self.plaintext_len {
            return Err(Error::TooLarge);
        }
        self.plaintext_written = next_written;
        self.emit_header(out);

        if !self.pending.is_empty() {
            let need = SUBCHUNK_BYTES - self.pending.len();
            let take = need.min(input.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.pending.len() == SUBCHUNK_BYTES {
                let block = std::mem::take(&mut self.pending);
                self.seal_block(&block, out)?;
                self.pending = block;
                self.pending.clear();
            }
        }
        while input.len() >= SUBCHUNK_BYTES {
            let (block, rest) = input.split_at(SUBCHUNK_BYTES);
            self.seal_block(block, out)?;
            input = rest;
        }
        if !input.is_empty() {
            self.pending.extend_from_slice(input);
        }
        Ok(())
    }

    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<()> {
        if self.plaintext_written != self.plaintext_len {
            return Err(Error::Malformed);
        }
        self.emit_header(out);
        if !self.pending.is_empty() || self.plaintext_len == 0 {
            let block = std::mem::take(&mut self.pending);
            self.seal_block(&block, out)?;
        }
        if self.next_index != self.total_subchunks {
            return Err(Error::Malformed);
        }
        Ok(())
    }
}

pub struct PieceOpener {
    cipher: Aes256Gcm,
    header_bytes: Vec<u8>,
    next_index: u32,
    finished: bool,
}

impl PieceOpener {
    pub fn new(header_bytes: &[u8], key: &PieceKey) -> Result<Self> {
        Ok(Self {
            cipher: cipher(key)?,
            header_bytes: header_bytes.to_vec(),
            next_index: 0,
            finished: false,
        })
    }

    pub fn next_index(&self) -> u32 {
        self.next_index
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn open_next(&mut self, sealed_subchunk: &[u8], last: bool) -> Result<Vec<u8>> {
        if self.finished {
            return Err(Error::OutOfRange);
        }
        if sealed_subchunk.len() < TAG_BYTES || sealed_subchunk.len() > SEALED_SUBCHUNK_BYTES {
            return Err(Error::Malformed);
        }
        if !last && sealed_subchunk.len() != SEALED_SUBCHUNK_BYTES {
            return Err(Error::Malformed);
        }
        let index = self.next_index;
        let aad = aad(&self.header_bytes, index, last);
        let plain = self
            .cipher
            .decrypt(
                &Nonce::from(nonce(index)),
                Payload {
                    msg: sealed_subchunk,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Auth)?;
        self.next_index = self.next_index.checked_add(1).ok_or(Error::TooLarge)?;
        if last {
            self.finished = true;
        }
        Ok(plain)
    }
}

/// Seal `plaintext` as sub-chunks of at most [`SUBCHUNK_BYTES`]. An empty
/// plaintext seals as one empty sub-chunk, so every piece has a last
/// sub-chunk to authenticate.
pub fn seal_piece(header: &Header<'_>, key: &PieceKey, plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut sealer = PieceSealer::new(header, key, plaintext.len() as u64)?;
    let mut out = Vec::with_capacity(sealer.sealed_len() as usize);
    sealer.push(plaintext, &mut out)?;
    sealer.finish(&mut out)?;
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
}

impl<'a> SealedPiece<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let Some((header, header_len)) = Header::parse_prefix(bytes)? else {
            return Err(Error::Malformed);
        };
        let (header_bytes, body) = bytes.split_at(header_len);

        if body.len() > max_sealed_body_bytes() {
            return Err(Error::TooLarge);
        }
        let count = body.len().div_ceil(SEALED_SUBCHUNK_BYTES);
        let last_len = body.len() - count.saturating_sub(1) * SEALED_SUBCHUNK_BYTES;
        if count == 0 || last_len < TAG_BYTES {
            return Err(Error::Malformed);
        }
        Ok(Self {
            header,
            header_bytes,
            body,
            count: u32::try_from(count).map_err(|_| Error::TooLarge)?,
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
        self.header.key_for(transport, expected)
    }

    pub fn open_subchunk(&self, key: &PieceKey, index: u32) -> Result<Vec<u8>> {
        if index >= self.count {
            return Err(Error::OutOfRange);
        }
        let start = usize::try_from(index).map_err(|_| Error::OutOfRange)? * SEALED_SUBCHUNK_BYTES;
        let msg = &self.body[start..self.body.len().min(start + SEALED_SUBCHUNK_BYTES)];
        let aad = aad(self.header_bytes, index, index + 1 == self.count);
        cipher(key)?
            .decrypt(&Nonce::from(nonce(index)), Payload { msg, aad: &aad })
            .map_err(|_| Error::Auth)
    }
}

pub fn open_piece(sealed: &[u8], key: &PieceKey) -> Result<Vec<u8>> {
    let piece = SealedPiece::parse(sealed)?;
    let mut opener = PieceOpener::new(piece.header_bytes, key)?;
    let mut out = Vec::new();
    for index in 0..piece.subchunk_count() {
        let start = usize::try_from(index).map_err(|_| Error::OutOfRange)? * SEALED_SUBCHUNK_BYTES;
        let msg = &piece.body[start..piece.body.len().min(start + SEALED_SUBCHUNK_BYTES)];
        out.extend_from_slice(&opener.open_next(msg, index + 1 == piece.subchunk_count())?);
    }
    Ok(out)
}
