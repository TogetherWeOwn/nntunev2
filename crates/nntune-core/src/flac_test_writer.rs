//! A small FLAC writer for tests: fixed-size frames of independent CONSTANT
//! or VERBATIM subframes, so the same samples can be stored in byte layouts
//! no encoder chose.

/// A metadata block: RFC 9639 type and payload.
pub type Block = (u8, Vec<u8>);

pub struct Format {
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
    pub block: u16,
}

pub fn stream_info(format: &Format, samples: u64, md5: [u8; 16]) -> [u8; 34] {
    let mut info = [0; 34];
    info[..2].copy_from_slice(&format.block.to_be_bytes());
    info[2..4].copy_from_slice(&format.block.to_be_bytes());
    let packed = (u64::from(format.sample_rate) << 44)
        | (u64::from(format.channels - 1) << 41)
        | (u64::from(format.bits_per_sample - 1) << 36)
        | samples;
    info[10..18].copy_from_slice(&packed.to_be_bytes());
    info[18..].copy_from_slice(&md5);
    info
}

/// FLAC's MD5 of interleaved samples.
pub fn md5(format: &Format, pcm: &[i32]) -> [u8; 16] {
    let width = usize::from(format.bits_per_sample.div_ceil(8));
    let bytes: Vec<u8> = pcm
        .iter()
        .flat_map(|s| s.to_le_bytes()[..width].to_vec())
        .collect();
    md5::compute(bytes).0
}

pub fn flac(info: &[u8; 34], blocks: &[Block], audio: &[u8]) -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    block(&mut out, blocks.is_empty(), 0, info);
    for (index, (kind, payload)) in blocks.iter().enumerate() {
        block(&mut out, index + 1 == blocks.len(), *kind, payload);
    }
    out.extend_from_slice(audio);
    out
}

/// A complete stream with a declared length and MD5.
pub fn encode(format: &Format, pcm: &[i32], blocks: &[Block]) -> Vec<u8> {
    let samples = (pcm.len() / usize::from(format.channels)) as u64;
    let info = stream_info(format, samples, md5(format, pcm));
    flac(&info, blocks, &frames(format, pcm).concat())
}

pub fn frames(format: &Format, pcm: &[i32]) -> Vec<Vec<u8>> {
    let per_frame = usize::from(format.block) * usize::from(format.channels);
    pcm.chunks(per_frame)
        .enumerate()
        .map(|(number, samples)| frame(format, number as u32, samples))
        .collect()
}

fn frame(format: &Format, number: u32, pcm: &[i32]) -> Vec<u8> {
    let channels = usize::from(format.channels);
    let block = (pcm.len() / channels) as u16;
    let mut out = vec![0xff, 0xf8, 0x70, (format.channels - 1) << 4];
    utf8(&mut out, number);
    out.extend_from_slice(&(block - 1).to_be_bytes());
    out.push(0);
    let mut bits = Bits::default();
    for channel in 0..channels {
        let samples = pcm.iter().skip(channel).step_by(channels);
        if samples.clone().all(|&s| s == pcm[channel]) {
            bits.put(0, 8);
            bits.put(pcm[channel], format.bits_per_sample);
        } else {
            bits.put(2, 8);
            for &sample in samples {
                bits.put(sample, format.bits_per_sample);
            }
        }
    }
    out.extend_from_slice(&bits.finish());
    out.extend_from_slice(&[0, 0]);
    let header = frame_header_len(&out);
    reseal(&mut out, header);
    out
}

/// Header length of a frame from [`frames`].
pub fn frame_header_len(frame: &[u8]) -> usize {
    4 + frame[4].leading_ones().max(1) as usize + 2 + 1
}

/// Recompute a frame's header CRC-8 and frame CRC-16 after an edit.
pub fn reseal(frame: &mut [u8], header_len: usize) {
    frame[header_len - 1] = crc8(&frame[..header_len - 1]);
    let end = frame.len() - 2;
    let crc = crc16(&frame[..end]);
    frame[end..].copy_from_slice(&crc.to_be_bytes());
}

/// STREAMINFO, the later blocks and the audio of a FLAC file.
pub fn split(flac: &[u8]) -> ([u8; 34], Vec<Block>, &[u8]) {
    let info: [u8; 34] = flac[8..42].try_into().unwrap();
    let mut blocks = Vec::new();
    let mut at = 42;
    let mut last = flac[4] & 0x80 != 0;
    while !last {
        let len = u32::from_be_bytes([0, flac[at + 1], flac[at + 2], flac[at + 3]]) as usize;
        last = flac[at] & 0x80 != 0;
        blocks.push((flac[at] & 0x7f, flac[at + 4..at + 4 + len].to_vec()));
        at += 4 + len;
    }
    (info, blocks, &flac[at..])
}

pub fn comment(vendor: &str, fields: &[&str]) -> Block {
    let mut out = (vendor.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(vendor.as_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    for field in fields {
        out.extend_from_slice(&(field.len() as u32).to_le_bytes());
        out.extend_from_slice(field.as_bytes());
    }
    (4, out)
}

pub fn picture(picture_type: u32, mime: &str, description: &str, data: &[u8]) -> Block {
    let mut out = picture_type.to_be_bytes().to_vec();
    for text in [mime, description] {
        out.extend_from_slice(&(text.len() as u32).to_be_bytes());
        out.extend_from_slice(text.as_bytes());
    }
    for value in [640, 480, 24, 0, data.len() as u32] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(data);
    (6, out)
}

fn block(out: &mut Vec<u8>, last: bool, kind: u8, payload: &[u8]) {
    out.push(u8::from(last) << 7 | kind);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
    out.extend_from_slice(payload);
}

fn utf8(out: &mut Vec<u8>, number: u32) {
    let len = match number {
        0..0x80 => return out.push(number as u8),
        0x80..0x800 => 2,
        0x800..0x1_0000 => 3,
        0x1_0000..0x20_0000 => 4,
        0x20_0000..0x400_0000 => 5,
        _ => 6,
    };
    out.push((0xff00_u16 >> len) as u8 | (number >> (6 * (len - 1))) as u8);
    for shift in (0..len - 1).rev() {
        out.push(0x80 | ((number >> (6 * shift)) & 0x3f) as u8);
    }
}

fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ byte, |c, _| {
            (c << 1) ^ if c & 0x80 != 0 { 7 } else { 0 }
        })
    })
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ (u16::from(byte) << 8), |c, _| {
            (c << 1) ^ if c & 0x8000 != 0 { 0x8005 } else { 0 }
        })
    })
}

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    acc: u64,
    filled: u32,
}

impl Bits {
    fn put(&mut self, value: i32, width: u8) {
        let mask = (1_u64 << width) - 1;
        self.acc = (self.acc << width) | (i64::from(value) as u64 & mask);
        self.filled += u32::from(width);
        while self.filled >= 8 {
            self.filled -= 8;
            self.out.push((self.acc >> self.filled) as u8);
        }
        self.acc &= (1 << self.filled) - 1;
    }

    fn finish(mut self) -> Vec<u8> {
        if self.filled > 0 {
            self.out.push((self.acc << (8 - self.filled)) as u8);
        }
        self.out
    }
}
