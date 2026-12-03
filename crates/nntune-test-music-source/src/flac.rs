//! Runtime-synthesized FLAC: STREAMINFO + VORBIS_COMMENT + VERBATIM frames.
//!
//! Original generated test data (a mono sine tone), so no audio file is
//! committed and no third-party recording is involved. VERBATIM subframes
//! keep the encoder tiny; every frame carries the full 4096-sample block.

const SAMPLE_RATE: u32 = 44_100;
const BLOCK: usize = 4096;

/// Encode `frames` blocks of a mono 16-bit sine at `hz`, tagged with `tags`.
pub fn tone(hz: u32, frames: u32, tags: &[(&str, &str)]) -> Vec<u8> {
    let total = frames as u64 * BLOCK as u64;
    let mut out = b"fLaC".to_vec();

    // STREAMINFO (34 bytes). Frame sizes and MD5 are left as "unknown" (0).
    out.extend_from_slice(&[0x00, 0x00, 0x00, 34]);
    out.extend_from_slice(&(BLOCK as u16).to_be_bytes());
    out.extend_from_slice(&(BLOCK as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    // 20 bits rate | 3 bits channels-1 (0) | 5 bits bps-1 (15) | 36 bits total.
    let packed: u64 = (u64::from(SAMPLE_RATE) << 44) | (15u64 << 36) | total;
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0; 16]);

    // VORBIS_COMMENT, marked as the last metadata block.
    let mut vc = Vec::new();
    let vendor = b"nntune-test-music-source";
    vc.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    vc.extend_from_slice(vendor);
    vc.extend_from_slice(&(tags.len() as u32).to_le_bytes());
    for (key, value) in tags {
        let entry = format!("{key}={value}");
        vc.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        vc.extend_from_slice(entry.as_bytes());
    }
    let len = vc.len() as u32;
    out.extend_from_slice(&[0x84, (len >> 16) as u8, (len >> 8) as u8, len as u8]);
    out.extend_from_slice(&vc);

    let step = 2.0 * std::f64::consts::PI * f64::from(hz) / f64::from(SAMPLE_RATE);
    for frame in 0..frames {
        assert!(frame < 128, "single-byte frame numbers only");
        // Sync + fixed blocking, block 4096 (0xC), 44.1 kHz (0x9), mono,
        // 16-bit (0b100), then the UTF-8 frame number and CRC-8.
        let start = out.len();
        out.extend_from_slice(&[0xFF, 0xF8, 0xC9, 0x08, frame as u8]);
        out.push(crc8(&out[start..]));
        out.push(0x02); // VERBATIM subframe, no wasted bits.
        for i in 0..BLOCK {
            let n = u64::from(frame) * BLOCK as u64 + i as u64;
            let sample = ((n as f64 * step).sin() * 8000.0).round() as i16;
            out.extend_from_slice(&sample.to_be_bytes());
        }
        let crc = crc16(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

/// Duration in milliseconds of a [`tone`] with `frames` blocks.
pub fn duration_ms(frames: u32) -> u32 {
    (u64::from(frames) * BLOCK as u64 * 1000 / u64::from(SAMPLE_RATE)) as u32
}

pub(crate) fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub(crate) fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for byte in data {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}
