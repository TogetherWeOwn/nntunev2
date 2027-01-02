use std::ops::Range;

pub(crate) const CHANNEL_MASK: &str = "WAVEFORMATEXTENSIBLE_CHANNEL_MASK";
const MAX_SEEK_POINTS: usize = 65_536;

#[derive(Debug)]
struct SeekPoint {
    sample: u64,
    offset: u64,
    samples: u16,
}

/// Sparse, whole-frame seek geometry for one exact FLAC plaintext layout.
/// This does not authenticate bytes or authorize a storage read.
#[derive(Debug)]
pub struct FlacSeekIndex {
    points: Vec<SeekPoint>,
    audio_start: u64,
    audio_len: u64,
    sample_rate: u32,
    total_samples: u64,
}

impl FlacSeekIndex {
    pub(crate) fn new(sample_rate: u32, audio_start: u64) -> Self {
        Self {
            points: Vec::new(),
            audio_start,
            audio_len: 0,
            sample_rate,
            total_samples: 0,
        }
    }

    /// Record the next contiguous validated frame. The end is an absolute
    /// plaintext offset, while embedded FLAC seek points are audio-relative.
    pub(crate) fn record_frame(&mut self, samples: u16, frame_end: u64) -> Result<(), ()> {
        if samples == 0 || self.sample_rate == 0 {
            return Err(());
        }
        let audio_len = frame_end
            .checked_sub(self.audio_start)
            .filter(|&len| len > self.audio_len)
            .ok_or(())?;
        let total_samples = self
            .total_samples
            .checked_add(u64::from(samples))
            .ok_or(())?;
        let interval = 5 * u64::from(self.sample_rate);
        if self
            .points
            .last()
            .is_none_or(|p| self.total_samples - p.sample >= interval)
        {
            if self.points.len() == MAX_SEEK_POINTS {
                return Err(());
            }
            self.points.try_reserve(1).map_err(|_| ())?;
            self.points.push(SeekPoint {
                sample: self.total_samples,
                offset: self.audio_len,
                samples,
            });
        }
        self.audio_len = audio_len;
        self.total_samples = total_samples;
        Ok(())
    }

    /// Duration of the validated PCM, rounded up to the next millisecond.
    pub fn duration_ms(&self) -> Option<u64> {
        if self.sample_rate == 0 || self.total_samples == 0 {
            return None;
        }
        let millis = self.total_samples.checked_mul(1000)?;
        Some(millis.div_ceil(u64::from(self.sample_rate)))
    }

    /// Whole-frame, half-open range in the indexed plaintext. Seek back to
    /// the anchor at or before the start, and stop before the first anchor
    /// at or after the exclusive end (or at EOF).
    pub fn plaintext_range(&self, millis: Range<u64>) -> Option<Range<u64>> {
        if millis.start >= millis.end {
            return None;
        }
        let rate = u128::from(self.sample_rate);
        let first = u128::from(millis.start) * rate / 1000;
        if first >= u128::from(self.total_samples) {
            return None;
        }
        let limit = (u128::from(millis.end) * rate).div_ceil(1000);
        let start = self
            .points
            .partition_point(|p| u128::from(p.sample) <= first)
            .checked_sub(1)?;
        let end = self
            .points
            .partition_point(|p| u128::from(p.sample) < limit);
        let end_offset = self.points.get(end).map_or(self.audio_len, |p| p.offset);
        Some(
            self.audio_start.checked_add(self.points[start].offset)?
                ..self.audio_start.checked_add(end_offset)?,
        )
    }
}

/// The minimal stored FLAC preamble: the source STREAMINFO, the source
/// channel mask when it declared one, and a seek table for this exact layout.
/// Moves `seek` to address the stored file, whose audio follows unchanged.
pub(crate) fn stored_preamble(
    stream_info: &[u8; 34],
    channel_mask: Option<u32>,
    seek: &mut FlacSeekIndex,
) -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    block_header(&mut out, 0, stream_info.len());
    out.extend_from_slice(stream_info);
    if let Some(mask) = channel_mask {
        const VENDOR: &[u8] = b"NNTune";
        let field = format!("{CHANNEL_MASK}=0x{mask:x}");
        block_header(&mut out, 4, 12 + VENDOR.len() + field.len());
        out.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
        out.extend_from_slice(VENDOR);
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&(field.len() as u32).to_le_bytes());
        out.extend_from_slice(field.as_bytes());
    }
    block_header(&mut out, 0x80 | 3, seek.points.len() * 18);
    for point in &seek.points {
        out.extend_from_slice(&point.sample.to_be_bytes());
        out.extend_from_slice(&point.offset.to_be_bytes());
        out.extend_from_slice(&point.samples.to_be_bytes());
    }
    seek.audio_start = out.len() as u64;
    out
}

fn block_header(out: &mut Vec<u8>, flags: u8, len: usize) {
    out.push(flags);
    out.extend_from_slice(&(len as u32).to_be_bytes()[1..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonadvancing_or_empty_seek_frames_without_changing_index() {
        let mut seek = FlacSeekIndex::new(1, 42);
        assert_eq!(seek.record_frame(5, 53), Ok(()));
        for (samples, end) in [(0, 54), (5, 53), (5, 52), (5, 41)] {
            assert_eq!(seek.record_frame(samples, end), Err(()));
            assert_eq!(seek.duration_ms(), Some(5_000));
            assert_eq!(seek.plaintext_range(0..5_000), Some(42..53));
        }
        assert_eq!(seek.record_frame(5, u64::MAX), Ok(()));
        assert_eq!(seek.plaintext_range(5_000..10_000), Some(53..u64::MAX));
    }
}
