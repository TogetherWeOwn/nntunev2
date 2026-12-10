/// The fields of a FLAC STREAMINFO block the engine needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
    pub min_block: u16,
    pub max_block: u16,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits: u8,
    /// Zero when the encoder did not know the length.
    pub total_samples: u64,
}

pub const STREAMINFO_BYTES: usize = 34;

impl StreamInfo {
    pub fn parse(b: &[u8; STREAMINFO_BYTES]) -> Self {
        let sample_rate =
            (u32::from(b[10]) << 12) | (u32::from(b[11]) << 4) | u32::from(b[12] >> 4);
        let total_samples = (u64::from(b[13] & 0x0f) << 32)
            | (u64::from(b[14]) << 24)
            | (u64::from(b[15]) << 16)
            | (u64::from(b[16]) << 8)
            | u64::from(b[17]);
        Self {
            min_block: u16::from_be_bytes([b[0], b[1]]),
            max_block: u16::from_be_bytes([b[2], b[3]]),
            sample_rate,
            channels: ((b[12] >> 1) & 0x07) + 1,
            bits: (((b[12] & 1) << 4) | (b[13] >> 4)) + 1,
            total_samples,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_packed_fields() {
        let mut b = [0u8; STREAMINFO_BYTES];
        b[0..2].copy_from_slice(&4096u16.to_be_bytes());
        b[2..4].copy_from_slice(&4096u16.to_be_bytes());
        // 96000 Hz = 0x17700, 2 channels, 24 bits, 5_000_000 samples
        b[10] = 0x17;
        b[11] = 0x70;
        b[12] = (1 << 1) | ((23 >> 4) & 1);
        b[13] = ((23 & 0x0f) << 4) | ((5_000_000u64 >> 32) as u8 & 0x0f);
        b[14..18].copy_from_slice(&(5_000_000u32).to_be_bytes());
        let info = StreamInfo::parse(&b);
        assert_eq!(info.sample_rate, 96_000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.bits, 24);
        assert_eq!(info.total_samples, 5_000_000);
        assert_eq!(info.max_block, 4096);
    }
}
