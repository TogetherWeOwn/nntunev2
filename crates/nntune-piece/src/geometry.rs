use core::ops::Range;

use crate::{Error, PieceIndex, Result, PIECE_MS};

/// Where a track's pieces fall. Pieces are cut by byte offset at the track's
/// average bitrate, so the whole track is exact and a piece is only close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceGeometry {
    plaintext_bytes: u64,
    duration_ms: u64,
    piece_bytes: u64,
    piece_count: u32,
}

impl PieceGeometry {
    pub fn new(plaintext_bytes: u64, duration_ms: u64) -> Result<Self> {
        Self::with_piece_ms(plaintext_bytes, duration_ms, PIECE_MS)
    }

    pub fn short(plaintext_bytes: u64, duration_ms: u64) -> Result<Self> {
        Self::with_piece_ms(plaintext_bytes, duration_ms, 2_000)
    }

    fn with_piece_ms(plaintext_bytes: u64, duration_ms: u64, piece_ms: u64) -> Result<Self> {
        if plaintext_bytes == 0 || duration_ms == 0 {
            return Err(Error::BadGeometry);
        }
        let piece_bytes = (u128::from(plaintext_bytes) * u128::from(piece_ms)
            / u128::from(duration_ms))
        .clamp(1, u128::from(plaintext_bytes));
        // The player counts pieces from the duration alone, so this must too.
        let piece_count = u32::try_from(duration_ms.div_ceil(piece_ms).min(plaintext_bytes))
            .map_err(|_| Error::BadGeometry)?;
        Ok(Self {
            plaintext_bytes,
            duration_ms,
            piece_bytes: u64::try_from(piece_bytes).map_err(|_| Error::BadGeometry)?,
            piece_count,
        })
    }

    pub fn piece_count(&self) -> u32 {
        self.piece_count
    }

    /// The plaintext byte range of piece `n`: never empty. The last one ends the
    /// track, so it also holds the bytes that rounding left over.
    pub fn piece_range(&self, n: PieceIndex) -> Option<Range<u64>> {
        if n.0 >= self.piece_count {
            return None;
        }
        let start = u64::from(n.0) * self.piece_bytes;
        let end = if n.0 + 1 == self.piece_count {
            self.plaintext_bytes
        } else {
            start + self.piece_bytes
        };
        Some(start..end)
    }

    /// Milliseconds of listening clock a byte range costs, rounded up. The
    /// server clock and the piece cut share this one conversion.
    pub fn audio_ms(&self, range_bytes: u64) -> u64 {
        let ms = (u128::from(range_bytes) * u128::from(self.duration_ms))
            .div_ceil(u128::from(self.plaintext_bytes));
        u64::try_from(ms).unwrap_or(u64::MAX)
    }
}
