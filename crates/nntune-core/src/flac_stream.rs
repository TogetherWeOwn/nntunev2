use crate::flac_continuity::FrameContinuity;
use crate::flac_frame::FrameReader;
use crate::flac_preamble::{FlacPreamble, MetadataSink, StreamInfo};
use crate::flac_prepare::FlacSeekIndex;

/// What an import sees while the stream is validated. Nothing it observes
/// is proven until `finish_with_index` accepts the whole stream.
pub(crate) trait StreamObserver: MetadataSink {
    /// Told once, at the first audio byte, the STREAMINFO every frame is
    /// checked against.
    fn stream(&mut self, _info: &StreamInfo) {}
    /// Asked once, at the first audio byte: decode samples even when
    /// STREAMINFO declares no MD5.
    fn wants_pcm(&self) -> bool;
    /// Received bytes from the first frame on.
    fn audio(&mut self, bytes: &[u8]);
    /// One frame's interleaved samples, after its CRCs and order are checked.
    fn frame(&mut self, depth: u8, pcm: &[i32]);
}

impl StreamObserver for () {
    fn wants_pcm(&self) -> bool {
        false
    }
    fn audio(&mut self, _: &[u8]) {}
    fn frame(&mut self, _: u8, _: &[i32]) {}
}

#[derive(Default)]
pub(crate) struct FlacStream {
    preamble: FlacPreamble,
    continuity: Option<FrameContinuity>,
    header: [u8; 16],
    filled: usize,
    frame: Option<FrameReader>,
    frame_bytes: u64,
    pcm_md5: Option<md5::Context>,
    pcm_scratch: Option<Vec<i32>>,
    collect_seek: bool,
    bytes_seen: u64,
    seek: Option<FlacSeekIndex>,
    failed: bool,
}

impl FlacStream {
    pub(crate) fn new(collect_seek: bool) -> Self {
        Self {
            collect_seek,
            ..Self::default()
        }
    }

    pub(crate) fn push(&mut self, input: &[u8]) -> Result<(), ()> {
        self.push_observed(input, &mut ())
    }

    pub(crate) fn push_observed(
        &mut self,
        input: &[u8],
        observer: &mut impl StreamObserver,
    ) -> Result<(), ()> {
        if self.failed {
            return Err(());
        }
        self.consume(input, observer)
            .inspect_err(|()| self.failed = true)
    }

    pub(crate) fn stream_info(&self) -> Option<StreamInfo> {
        self.continuity.as_ref().map(|c| *c.stream_info())
    }

    fn consume(&mut self, mut input: &[u8], observer: &mut impl StreamObserver) -> Result<(), ()> {
        if self.collect_seek {
            self.bytes_seen = self.bytes_seen.checked_add(input.len() as u64).ok_or(())?;
        }
        if self.continuity.is_none() {
            let Some((info, audio)) = self.preamble.push_with(input, observer)? else {
                return Ok(());
            };
            input = audio;
            if self.collect_seek {
                let audio_start = self.bytes_seen - audio.len() as u64;
                self.seek = Some(FlacSeekIndex::new(info.sample_rate, audio_start));
            }
            self.continuity = Some(FrameContinuity::new(&info));
            observer.stream(&info);
            // RFC 9639: an all-zero checksum means it is not provided.
            if info.pcm_md5 != [0; 16] {
                self.pcm_md5 = Some(md5::Context::new());
            }
            if self.pcm_md5.is_some() || observer.wants_pcm() {
                self.pcm_scratch = Some(Vec::new());
            }
        }
        observer.audio(input);
        let continuity = self.continuity.as_mut().ok_or(())?;
        let frame_sizes = self.preamble.frame_sizes();
        while let Some((&byte, rest)) = input.split_first() {
            if let Some(frame) = &mut self.frame {
                let available = (*frame_sizes.end() - self.frame_bytes).min(input.len() as u64);
                let mut frame_input = &input[..available as usize];
                let complete = frame.read(&mut frame_input)?;
                let consumed = available as usize - frame_input.len();
                self.frame_bytes += consumed as u64;
                input = &input[consumed..];
                if !complete && self.frame_bytes < *frame_sizes.end() {
                    return Ok(());
                }
                if !complete || !frame_sizes.contains(&self.frame_bytes) {
                    return Err(());
                }
                let (header, pcm) = continuity.accept_with_pcm(self.frame.take().ok_or(())?)?;
                match pcm {
                    Some(pcm) => {
                        if let Some(md5) = &mut self.pcm_md5 {
                            pcm_bytes(header.bits_per_sample, &pcm, |bytes| md5.consume(bytes));
                        }
                        observer.frame(header.bits_per_sample, &pcm);
                        self.pcm_scratch = Some(pcm);
                    }
                    None if self.pcm_md5.is_some() => return Err(()),
                    None => {}
                }
                if let Some(seek) = &mut self.seek {
                    let frame_end = self.bytes_seen - input.len() as u64;
                    seek.record_frame(header.block_size, frame_end)?;
                }
            } else {
                *self.header.get_mut(self.filled).ok_or(())? = byte;
                self.filled += 1;
                input = rest;
                let mut header = &self.header[..self.filled];
                if let Some(frame) = FrameReader::start_with_pcm(
                    &mut header,
                    continuity.stream_info(),
                    &mut self.pcm_scratch,
                )? {
                    if !header.is_empty() || self.filled as u64 >= *frame_sizes.end() {
                        return Err(());
                    }
                    self.frame_bytes = self.filled as u64;
                    self.frame = Some(frame);
                    self.filled = 0;
                } else if self.filled == self.header.len() {
                    return Err(());
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn finish_at_eof(self) -> Result<(), ()> {
        self.finish_with_index().map(|_| ())
    }

    pub(crate) fn finish_with_index(self) -> Result<Option<FlacSeekIndex>, ()> {
        if self.failed || self.filled != 0 || self.frame.is_some() {
            return Err(());
        }
        let continuity = self.continuity.ok_or(())?;
        let expected = continuity.stream_info().pcm_md5;
        continuity.finish_at_frame_boundary()?;
        if self.pcm_md5.map_or([0; 16], |md5| md5.finalize().0) != expected {
            return Err(());
        }
        Ok(self.seek)
    }
}

/// FLAC's MD5 layout: signed little-endian, interleaved by sample, each
/// sample sign-extended to a whole byte. MD5 is FLAC's format checksum only,
/// not an authentication primitive; imports hash the same bytes with SHA-256.
pub(crate) fn pcm_bytes(depth: u8, pcm: &[i32], mut sink: impl FnMut(&[u8])) {
    let width = usize::from(depth.div_ceil(8));
    let mut buf = [0; 1024];
    for chunk in pcm.chunks(256) {
        let bytes = &mut buf[..chunk.len() * width];
        for (&sample, dest) in chunk.iter().zip(bytes.chunks_exact_mut(width)) {
            dest.copy_from_slice(&sample.to_le_bytes()[..width]);
        }
        sink(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{collections::HashSet, fs, path::Path};

    const FIRST: &[u8] = &[255, 248, 105, 2, 0, 15, 183, 0, 42, 122, 221];
    const TAIL: &[u8] = &[255, 248, 105, 2, 1, 2, 129, 0, 42, 157, 29];

    fn metadata(total: u64) -> Vec<u8> {
        let mut bytes = b"fLaC\0\0\0\x22\0\x10\0\x10\0\0\0\0\0\0".to_vec();
        bytes.extend_from_slice(&((44_100_u64 << 44) | (7 << 36) | total).to_be_bytes());
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(&[0x81, 0, 0, 2, 0, 0]);
        bytes
    }

    #[test]
    fn accepts_complete_flac_at_every_stream_split() {
        for frame_size in [0, FIRST.len() as u8] {
            let mut prefix = metadata(19);
            prefix[14] = frame_size;
            prefix[17] = frame_size;
            let wire = [prefix.as_slice(), FIRST, TAIL].concat();
            for split in 0..=wire.len() {
                let mut stream = FlacStream::default();
                stream.push(&wire[..split]).unwrap();
                stream.push(&[]).unwrap();
                stream.push(&wire[split..]).unwrap();
                assert_eq!(stream.finish_at_eof(), Ok(()), "split {split}");
            }
            let mut stream = FlacStream::default();
            for byte in wire.chunks(1) {
                stream.push(byte).unwrap();
            }
            assert_eq!(stream.finish_at_eof(), Ok(()));
        }
    }

    #[test]
    fn rejects_incomplete_frame_at_declared_byte_limit_without_waiting_for_more() {
        let limit = FIRST.len() - 1;
        let mut wire = metadata(19);
        wire[17] = limit as u8;
        wire.extend_from_slice(&FIRST[..limit]);
        for split in 0..wire.len() {
            let mut stream = FlacStream::new(true);
            assert_eq!(stream.push(&wire[..split]), Ok(()), "split {split}");
            assert_eq!(stream.push(&wire[split..]), Err(()), "split {split}");
            assert_eq!(stream.push(&FIRST[limit..]), Err(()), "split {split}");
            assert!(stream.finish_with_index().is_err());
        }
    }

    fn admin_upload_clips() -> Vec<Vec<u8>> {
        #[derive(serde::Deserialize)]
        struct Manifest {
            tracks: Vec<Track>,
        }

        #[derive(serde::Deserialize)]
        struct Track {
            file: String,
            bytes: usize,
            sha256: String,
        }

        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/synthetic-flac/admin-upload");
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest.tracks.len(), 10);
        let mut digests = HashSet::new();
        manifest
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                assert_eq!(track.file, format!("fixture-{}.flac", index + 1));
                let clip = fs::read(directory.join(&track.file)).unwrap();
                assert_eq!(clip.len(), track.bytes, "{}", track.file);
                let digest: String = Sha256::digest(&clip)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                assert_eq!(digest, track.sha256, "{}", track.file);
                assert!(digests.insert(digest), "duplicate fixture {}", track.file);
                clip
            })
            .collect()
    }

    #[test]
    fn accepts_each_admin_upload_clip_as_a_complete_flac_stream() {
        for (index, clip) in admin_upload_clips().iter().enumerate() {
            let mut stream = FlacStream::default();
            assert_eq!(
                stream.push(clip).and_then(|()| stream.finish_at_eof()),
                Ok(()),
                "fixture-{}.flac",
                index + 1
            );
        }
    }

    #[test]
    fn refuses_two_admin_upload_clips_concatenated_as_one_flac_stream() {
        let clips = admin_upload_clips();
        let mut stream = FlacStream::default();
        stream.push(&clips[0]).unwrap();
        assert_eq!(
            stream.push(&clips[1]).and_then(|()| stream.finish_at_eof()),
            Err(())
        );
    }

    #[test]
    fn rejects_truncation_and_pending_bytes_at_eof() {
        let wire = [metadata(19).as_slice(), FIRST, TAIL].concat();
        for end in 0..wire.len() {
            let mut stream = FlacStream::default();
            stream.push(&wire[..end]).unwrap();
            assert_eq!(stream.finish_at_eof(), Err(()), "prefix {end}");
        }
        let unknown_total = [metadata(0).as_slice(), FIRST].concat();
        let mut stream = FlacStream::default();
        stream.push(&unknown_total).unwrap();
        assert_eq!(stream.finish_at_eof(), Ok(()));
        for extra in [b"\0".as_slice(), &FIRST[..7]] {
            let mut stream = FlacStream::default();
            stream.push(&unknown_total).unwrap();
            stream.push(extra).unwrap();
            assert_eq!(stream.finish_at_eof(), Err(()));
        }
    }

    #[test]
    fn poisons_stream_on_bad_footer_or_duplicate_frame() {
        let mut bad_footer = TAIL.to_vec();
        *bad_footer.last_mut().unwrap() ^= 1;
        for invalid in [bad_footer.as_slice(), FIRST] {
            let mut stream = FlacStream::default();
            stream
                .push(&[metadata(0).as_slice(), FIRST].concat())
                .unwrap();
            assert_eq!(stream.push(invalid), Err(()));
            assert_eq!(stream.push(TAIL), Err(()));
            assert_eq!(stream.finish_at_eof(), Err(()));
        }
    }

    #[test]
    fn verifies_signed_interleaved_pcm_at_every_input_split() {
        let cases: &[(u8, u16, u128, &[u8])] = &[
            (
                12,
                192,
                0x29b95229c41b5562535dcb8c20cbb768,
                &[
                    0xff, 0xf8, 0x19, 0x14, 0, 0x11, 0, 0x5a, 0xb0, 0x0a, 0x34, 0x56, 0x21,
                ],
            ),
            (
                4,
                16,
                0x90d97e0a2645e00784876540a08e5c6f,
                &[
                    0xff, 0xf8, 0x69, 0x80, 0, 0x0f, 0x6a, 0x02, 0x87, 0x87, 0x87, 0x87, 0x87,
                    0x87, 0x87, 0x87, 0x02, 0x8b, 0xe2, 0xf8, 0xbe, 0x2f, 0x8b, 0xe2, 0xf8, 0xbe,
                    0x2f, 0x11, 0x44,
                ],
            ),
            (
                32,
                16,
                0xedc0e3d9615e142c54a0c0e89c6b557f,
                &[
                    0xff, 0xf8, 0x69, 0xa0, 0, 0x0f, 0x29, 0, 0xff, 0xff, 0xff, 0xff, 0, 0x80, 0,
                    0, 0, 0x80, 0x35, 0x36,
                ],
            ),
        ];
        for &(depth, block, md5, frame) in cases {
            let mut prefix = metadata(u64::from(block));
            prefix[8..10].copy_from_slice(&block.to_be_bytes());
            prefix[10..12].copy_from_slice(&block.to_be_bytes());
            let format =
                (44_100_u64 << 44) | (1 << 41) | (u64::from(depth - 1) << 36) | u64::from(block);
            prefix[18..26].copy_from_slice(&format.to_be_bytes());
            prefix[26..42].copy_from_slice(&md5.to_be_bytes());
            let wire = [prefix.as_slice(), frame].concat();
            for split in 0..=wire.len() {
                let mut stream = FlacStream::default();
                stream.push(&wire[..split]).unwrap();
                stream.push(&wire[split..]).unwrap();
                assert_eq!(stream.finish_at_eof(), Ok(()), "{depth}-bit split {split}");
            }
        }
    }

    #[test]
    fn rejects_wrong_checksum_after_valid_frames() {
        let mut prefix = metadata(19);
        prefix[26..42].copy_from_slice(&0x46d2be275ed2dd86ab2b5388f7346d15_u128.to_be_bytes());
        for matches in [true, false] {
            let mut stream = FlacStream::default();
            stream.push(&prefix).unwrap();
            stream.push(FIRST).unwrap();
            stream.push(TAIL).unwrap();
            assert_eq!(stream.finish_at_eof().is_ok(), matches);
            prefix[26] ^= 1;
        }
    }
}
