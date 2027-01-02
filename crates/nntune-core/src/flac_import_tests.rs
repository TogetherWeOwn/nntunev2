use std::collections::HashSet;
use std::{fs, path::Path};

use super::*;
use crate::flac_frame::FrameReader;
use crate::flac_frame_header::{FrameHeader, Position};
use crate::flac_preamble::{FlacPreamble, StreamInfo};
use crate::flac_test_writer::{self as writer, Format};

// SHA-256 of libFLAC 1.4.3's decoded output (`flac -d --force-raw-format
// --endian=little --sign=signed`) for the acoustid experiment's tone
// controls: T0 is the fixture, T6 to T11 are made from its samples.
const TONE: &str = "d51b268107984d1bccc5ed84d775fe7daeb0ec884f44195718b91c4023d27b90";
const ONE_BIT_FLIPPED: &str = "5cc1dd2c9ec69ddebe47c6459e56978a92555d7bb4c6137bf82208029e5f132e";
const CHANNELS_SWAPPED: &str = "28e23096e9272146a2a02ea32a0269c9128de7d51744aae1351d7e3deb221040";
const LEFT_ONLY: &str = "33b701cad888a2926c38b66015fd388ee0b2edcf44c22a350f00323d2741fa20";
const WIDENED_TO_24: &str = "428a0aee340be86a013faafd9fb77c399e7fa026679b7e7f95d94f3facabc42b";
const SILENCE_BEFORE: &str = "055d1303c8c914c03a288e8b279cad9b502ad2e267bd2240ab4cd3cda8ed5097";
const SILENCE_AFTER: &str = "f334ad48fdb0bda1b604e430513dd42e152e235d882b7c1a35e4f497bdd50732";

const STEREO_16: Format = Format {
    sample_rate: 44_100,
    channels: 2,
    bits_per_sample: 16,
    block: 4096,
};

fn tone() -> Vec<u8> {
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

    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cc0/player-engine-tone");
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    let track = &manifest.tracks[0];
    let bytes = fs::read(directory.join(&track.file)).unwrap();
    assert_eq!(bytes.len(), track.bytes);
    assert_eq!(hex(&Sha256::digest(&bytes)), track.sha256);
    bytes
}

#[derive(Default)]
struct Samples(Vec<i32>);

impl MetadataSink for Samples {
    fn block(&mut self, _: u8, _: u32) {}
    fn payload(&mut self, _: &[u8]) {}
}

impl StreamObserver for Samples {
    fn wants_pcm(&self) -> bool {
        true
    }
    fn audio(&mut self, _: &[u8]) {}
    fn frame(&mut self, _: u8, pcm: &[i32]) {
        self.0.extend_from_slice(pcm);
    }
}

fn decode(flac: &[u8]) -> Vec<i32> {
    let mut samples = Samples::default();
    let mut stream = FlacStream::default();
    stream.push_observed(flac, &mut samples).unwrap();
    stream.finish_at_eof().unwrap();
    samples.0
}

fn import(bytes: &[u8]) -> Result<FlacImport, ImportError> {
    let mut importer = FlacImporter::new();
    importer.push(bytes)?;
    importer.finish()
}

fn without_comment(blocks: &[(u8, Vec<u8>)]) -> Vec<(u8, Vec<u8>)> {
    blocks
        .iter()
        .filter(|(kind, _)| *kind != 4)
        .cloned()
        .collect()
}

fn with_tags(flac: &[u8], fields: &[&str]) -> Vec<u8> {
    let (info, blocks, audio) = writer::split(flac);
    let mut blocks = without_comment(&blocks);
    blocks.push(writer::comment("test", fields));
    writer::flac(&info, &blocks, audio)
}

#[test]
fn tone_samples_match_libflac_across_tags_art_and_recompression() {
    let tone = tone();
    let original = import(&tone).unwrap();
    assert_eq!(
        original.audio.key(),
        format!("flac-pcm.16b.44100hz.2ch.0x3.79380.{TONE}")
    );
    let (info, blocks, audio) = writer::split(&tone);
    let pcm = decode(&tone);
    let wrong_seek_point = [
        0_u64.to_be_bytes().as_slice(),
        &12_345_u64.to_be_bytes(),
        &4096_u16.to_be_bytes(),
    ]
    .concat();
    let mut decorated = blocks.clone();
    decorated.extend([
        writer::picture(3, "image/png", "Demo cover", b"not really a png"),
        (2, b"TEST application payload".to_vec()),
        (1, vec![0; 1000]),
        (3, wrong_seek_point),
    ]);
    let unknown_md5 = writer::stream_info(&STEREO_16, 79_380, [0; 16]);
    let variants = [
        with_tags(
            &tone,
            &[
                "ALBUM=Demo release",
                "TRACKNUMBER=12",
                "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x3",
            ],
        ),
        writer::flac(&info, &decorated, audio),
        writer::encode(&STEREO_16, &pcm, &[]),
        writer::encode(
            &Format {
                block: 1152,
                ..STEREO_16
            },
            &pcm,
            &blocks,
        ),
        writer::flac(
            &unknown_md5,
            &[],
            &writer::frames(&STEREO_16, &pcm).concat(),
        ),
    ];
    let mut received = HashSet::from([original.received.sha256]);
    for (index, variant) in variants.iter().enumerate() {
        let imported = import(variant).unwrap();
        assert_eq!(imported.audio, original.audio, "variant {index}");
        assert!(received.insert(imported.received.sha256), "variant {index}");
    }
}

#[test]
fn one_changed_sample_format_or_layout_is_another_identity() {
    let tone = tone();
    let original = import(&tone).unwrap().audio;
    let pcm = decode(&tone);
    let mut flipped = pcm.clone();
    flipped[pcm.len() / 2] ^= 1;
    let swapped: Vec<i32> = pcm.chunks(2).flat_map(|lr| [lr[1], lr[0]]).collect();
    let left: Vec<i32> = pcm.iter().step_by(2).copied().collect();
    let widened: Vec<i32> = pcm.iter().map(|sample| sample << 8).collect();
    let silence = vec![0; 22_050 * 2];
    let mono = Format {
        channels: 1,
        ..STEREO_16
    };
    let wide = Format {
        bits_per_sample: 24,
        ..STEREO_16
    };
    let changed = [
        (writer::encode(&STEREO_16, &flipped, &[]), ONE_BIT_FLIPPED),
        (writer::encode(&STEREO_16, &swapped, &[]), CHANNELS_SWAPPED),
        (writer::encode(&mono, &left, &[]), LEFT_ONLY),
        (writer::encode(&wide, &widened, &[]), WIDENED_TO_24),
        (
            writer::encode(&STEREO_16, &[silence.as_slice(), &pcm].concat(), &[]),
            SILENCE_BEFORE,
        ),
        (
            writer::encode(&STEREO_16, &[pcm.as_slice(), &silence].concat(), &[]),
            SILENCE_AFTER,
        ),
        (
            writer::encode(
                &Format {
                    sample_rate: 48_000,
                    ..STEREO_16
                },
                &pcm,
                &[],
            ),
            TONE,
        ),
        (
            with_tags(&tone, &["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x30"]),
            TONE,
        ),
    ];
    let mut keys = HashSet::from([original.key()]);
    for (flac, libflac) in &changed {
        let audio = import(flac).unwrap().audio;
        assert_eq!(hex(&audio.decoded_sha256), *libflac);
        assert!(keys.insert(audio.key()), "{}", audio.key());
    }
    let flipped = import(&changed[0].0).unwrap().audio;
    assert_eq!(
        (flipped.samples, flipped.channel_mask),
        (original.samples, original.channel_mask)
    );
}

fn ramp(channels: usize, samples: usize) -> Vec<i32> {
    (0..samples * channels)
        .map(|i| i32::from(i as u16 as i16))
        .collect()
}

#[test]
fn refuses_streams_that_cannot_prove_whole_exact_samples() {
    use ImportError::*;
    let tone = tone();
    let flipped = |at: usize| {
        let mut bytes = tone.clone();
        bytes[at] ^= 1;
        bytes
    };
    let format = Format {
        block: 256,
        ..STEREO_16
    };
    let pcm = ramp(2, 256 * 12);
    let frames = writer::frames(&format, &pcm);
    let declared = writer::stream_info(&format, 256 * 12, writer::md5(&format, &pcm));
    let unknown = writer::stream_info(&format, 0, [0; 16]);
    let no_md5 = writer::stream_info(&format, 256 * 12, [0; 16]);
    let resealed = |frame: usize, at: usize, byte: u8| {
        let mut frames = frames.clone();
        frames[frame][at] = byte;
        let header = writer::frame_header_len(&frames[frame]);
        writer::reseal(&mut frames[frame], header);
        writer::flac(&declared, &[], &frames.concat())
    };
    let spliced = [&frames[..5], &frames[6..8], &frames[7..]]
        .concat()
        .concat();
    let cases = [
        ("empty", Vec::new(), InvalidStream),
        ("not FLAC", b"RIFF\0\0\0\0WAVEfmt ".to_vec(), InvalidStream),
        (
            "cut inside a frame",
            tone[..tone.len() / 2].to_vec(),
            InvalidStream,
        ),
        (
            "one byte flipped in a frame",
            flipped(tone.len() - 100),
            InvalidStream,
        ),
        ("STREAMINFO MD5 changed", flipped(26), InvalidStream),
        (
            "ID3v1 trailer",
            [tone.as_slice(), b"TAG", &[0; 125]].concat(),
            InvalidStream,
        ),
        (
            "cut at a frame, length kept",
            writer::flac(&declared, &[], &frames[..9].concat()),
            InvalidStream,
        ),
        (
            "cut at a frame, length and MD5 unknown",
            writer::flac(&unknown, &[], &frames[..9].concat()),
            Unproven,
        ),
        (
            "whole, but length unknown",
            writer::flac(&unknown, &[], &frames.concat()),
            Unproven,
        ),
        (
            "frame dropped and another repeated",
            writer::flac(&no_md5, &[], &spliced),
            InvalidStream,
        ),
        ("frame says 48 kHz", resealed(5, 2, 0x7a), InvalidStream),
        ("frame says 24 bits", resealed(5, 3, 0x1c), InvalidStream),
        ("frame says mono", resealed(5, 3, 0x00), InvalidStream),
        (
            "mask names one speaker for two channels",
            with_tags(&tone, &["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x4"]),
            Unproven,
        ),
        (
            "two masks",
            with_tags(
                &tone,
                &[
                    "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x3",
                    "waveformatextensible_channel_mask=0x30",
                ],
            ),
            InvalidMetadata,
        ),
    ];
    assert!(import(&writer::flac(&declared, &[], &frames.concat())).is_ok());
    for (name, bytes, error) in cases {
        assert_eq!(import(&bytes).err(), Some(error), "{name}");
    }
}

fn evidence_stream() -> (Vec<u8>, Vec<(u8, Vec<u8>)>) {
    let format = Format {
        block: 64,
        ..STEREO_16
    };
    let blocks = vec![
        writer::comment(
            "vendor X",
            &[
                "ARTIST=A",
                "artist=B",
                "TITLE=Song",
                "TRACKNUMBER=3",
                "REPLAYGAIN_TRACK_GAIN=-6.50 dB",
                "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0X3",
                "EMPTY=",
            ],
        ),
        writer::picture(3, "image/png", "Front", &[1, 2, 3, 4, 5]),
        writer::picture(4, "image/jpeg", "Back ✓", &[9; 300]),
        (2, b"TESTapplication".to_vec()),
        (5, b"opaque cuesheet bytes".to_vec()),
        (1, vec![0; 64]),
    ];
    let flac = writer::encode(&format, &ramp(2, 64 * 5 + 7), &blocks);
    (flac, blocks)
}

#[test]
fn keeps_every_source_block_field_and_picture_with_provenance() {
    let (flac, blocks) = evidence_stream();
    let imported = import(&flac).unwrap();
    let source = &imported.source;
    let mut offset = 4;
    let payloads = [flac[8..42].to_vec()]
        .into_iter()
        .chain(blocks.iter().map(|b| b.1.clone()));
    for (block, payload) in source.blocks.iter().zip(payloads) {
        assert_eq!(block.offset, offset);
        assert_eq!(block.len as usize, payload.len());
        assert_eq!(block.sha256, <[u8; 32]>::from(Sha256::digest(&payload)));
        let raw = matches!(block.kind, 0 | 2 | 5).then_some(payload);
        assert_eq!(block.payload, raw, "kind {}", block.kind);
        offset += 4 + u64::from(block.len);
    }
    let kinds: Vec<u8> = source.blocks.iter().map(|b| b.kind).collect();
    assert_eq!(kinds, [0, 4, 6, 6, 2, 5, 1]);
    assert_eq!(offset, imported.storage.source_audio().start);
    assert_eq!(source.vendor.as_deref(), Some("vendor X"));
    let fields: Vec<(usize, &str, &str)> = source
        .fields
        .iter()
        .map(|f| (f.block, f.name.as_str(), f.value.as_str()))
        .collect();
    assert_eq!(
        fields,
        [
            (1, "ARTIST", "A"),
            (1, "artist", "B"),
            (1, "TITLE", "Song"),
            (1, "TRACKNUMBER", "3"),
            (1, "REPLAYGAIN_TRACK_GAIN", "-6.50 dB"),
            (1, "WAVEFORMATEXTENSIBLE_CHANNEL_MASK", "0X3"),
            (1, "EMPTY", ""),
        ]
    );
    let pictures: Vec<_> = source
        .pictures
        .iter()
        .map(|p| {
            assert_eq!(p.sha256, <[u8; 32]>::from(Sha256::digest(&p.data)));
            let size = (p.width, p.height, p.depth, p.colors);
            assert_eq!(size, (640, 480, 24, 0));
            (
                p.block,
                p.picture_type,
                p.mime.as_str(),
                p.description.as_str(),
                p.data.len(),
            )
        })
        .collect();
    assert_eq!(
        pictures,
        [
            (2, 3, "image/png", "Front", 5),
            (3, 4, "image/jpeg", "Back ✓", 300)
        ]
    );

    let preamble = imported.storage.preamble();
    let comment = writer::comment("NNTune", &["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x3"]).1;
    assert_eq!(&preamble[..4], b"fLaC");
    assert_eq!(&preamble[4..8], &[0, 0, 0, 34]);
    assert_eq!(&preamble[8..42], &flac[8..42]);
    assert_eq!(&preamble[42..46], &[4, 0, 0, comment.len() as u8]);
    assert_eq!(&preamble[46..46 + comment.len()], comment.as_slice());
    assert_eq!(preamble[46 + comment.len()], 0x83);

    let (_, plain, _) = writer::split(&flac);
    let plain = writer::flac(
        &flac[8..42].try_into().unwrap(),
        &without_comment(&plain),
        &flac[imported.storage.source_audio().start as usize..],
    );
    let preamble = import(&plain).unwrap().storage.preamble().to_vec();
    assert_eq!(
        preamble[42], 0x83,
        "no comment block without a declared mask"
    );
}

#[test]
fn imports_identically_at_every_chunk_split() {
    let (flac, _) = evidence_stream();
    let whole = import(&flac).unwrap();
    let same = |imported: FlacImport| {
        assert_eq!(imported.received, whole.received);
        assert_eq!(imported.audio, whole.audio);
        assert_eq!(imported.source, whole.source);
        assert_eq!(imported.storage.preamble(), whole.storage.preamble());
        assert_eq!(
            imported.storage.source_audio(),
            whole.storage.source_audio()
        );
    };
    for split in 0..=flac.len() {
        let mut importer = FlacImporter::new();
        importer.push(&flac[..split]).unwrap();
        importer.push(&[]).unwrap();
        importer.push(&flac[split..]).unwrap();
        same(importer.finish().unwrap());
    }
    let mut importer = FlacImporter::new();
    for byte in flac.chunks(1) {
        importer.push(byte).unwrap();
    }
    same(importer.finish().unwrap());
}

#[test]
fn bounds_and_validates_metadata_evidence() {
    use ImportError::*;
    let format = Format {
        block: 16,
        ..STEREO_16
    };
    let pcm = ramp(2, 40);
    let stream = |blocks: &[(u8, Vec<u8>)]| writer::encode(&format, &pcm, blocks);
    let padding = |count: usize| vec![(1, Vec::new()); count];
    let kept = |len: usize| (2, vec![7; len]);
    let room = MAX_EVIDENCE_BYTES - 34;
    let half = room / 2;
    let tiny = |count: usize| vec![writer::comment("v", &vec!["a="; count])];
    assert!(import(&stream(&padding(MAX_BLOCKS - 1))).is_ok());
    assert!(import(&stream(&tiny(MAX_FIELDS))).is_ok());
    assert!(import(&stream(&[kept(half), kept(room - half)])).is_ok());
    let mut bad_picture = writer::picture(3, "image/png", "", &[1, 2, 3]);
    bad_picture.1.push(0);
    let mut trailing = writer::comment("v", &["A=1"]);
    trailing.1.push(0);
    let mut latin1 = writer::comment("v", &["TITLE=Caf?"]);
    *latin1.1.last_mut().unwrap() = 0xe9;
    let cases = [
        (
            "too many blocks",
            vec![(1, Vec::new()); MAX_BLOCKS],
            MetadataLimit,
        ),
        (
            "too much evidence",
            vec![kept(half), kept(room - half + 1)],
            MetadataLimit,
        ),
        ("too many fields", tiny(MAX_FIELDS + 1), MetadataLimit),
        ("picture data length", vec![bad_picture], InvalidMetadata),
        (
            "field without =",
            vec![writer::comment("v", &["TITLE"])],
            InvalidMetadata,
        ),
        (
            "empty field name",
            vec![writer::comment("v", &["=x"])],
            InvalidMetadata,
        ),
        ("not UTF-8", vec![latin1], InvalidMetadata),
        ("comment trailing bytes", vec![trailing], InvalidMetadata),
        (
            "two comment blocks",
            vec![writer::comment("v", &[]), writer::comment("v", &[])],
            InvalidMetadata,
        ),
        (
            "mask without 0x",
            vec![writer::comment(
                "v",
                &["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=3"],
            )],
            InvalidMetadata,
        ),
        (
            "mask past 18 speakers",
            vec![writer::comment(
                "v",
                &["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x40003"],
            )],
            InvalidMetadata,
        ),
    ];
    for (name, blocks, error) in cases {
        assert_eq!(import(&stream(&blocks)).err(), Some(error), "{name}");
    }
}

fn stream_info(flac: &[u8]) -> StreamInfo {
    FlacPreamble::default().push(flac).unwrap().unwrap().0
}

/// Every sample from whole frames starting at `bytes`, and the first one's index.
fn decode_frames(mut bytes: &[u8], info: &StreamInfo) -> (u64, Vec<i32>) {
    let mut first = None;
    let mut pcm = Vec::new();
    while !bytes.is_empty() {
        let mut scratch = Some(Vec::new());
        let mut frame = FrameReader::start_with_pcm(&mut bytes, info, &mut scratch)
            .unwrap()
            .unwrap();
        assert!(frame.read(&mut bytes).unwrap());
        let (header, samples) = frame.finish_with_pcm().unwrap();
        let Position::Frame(number) = header.position else {
            panic!("fixed-size frames only");
        };
        first.get_or_insert(u64::from(number) * u64::from(info.max_block));
        pcm.extend(samples.unwrap());
    }
    (first.unwrap(), pcm)
}

#[test]
fn stored_flac_seeks_to_known_samples_after_metadata_shrinks() {
    let format = Format {
        sample_rate: 8000,
        channels: 2,
        bits_per_sample: 16,
        block: 1000,
    };
    let pcm = ramp(2, 8000 * 30);
    let art = writer::picture(3, "image/png", "big", &vec![5; 300_000]);
    let source = writer::encode(&format, &pcm, &[writer::comment("v", &["TITLE=x"]), art]);
    let imported = import(&source).unwrap();
    let plan = &imported.storage;
    let stored = [
        plan.preamble(),
        &source[plan.source_audio().start as usize..],
    ]
    .concat();
    assert!(plan.preamble().len() < 300);
    assert_eq!(stored.len() as u64, plan.stored_bytes());
    let info = stream_info(&stored);

    let mut legacy = FlacStream::new(true);
    legacy.push(&stored).unwrap();
    let legacy = legacy.finish_with_index().unwrap().unwrap();
    for millis in [0, 999, 4_999, 5_000, 12_345, 29_999] {
        let range = plan.seek().plaintext_range(millis..millis + 1).unwrap();
        assert_eq!(
            legacy.plaintext_range(millis..millis + 1),
            Some(range.clone())
        );
        let (first, samples) =
            decode_frames(&stored[range.start as usize..range.end as usize], &info);
        let wanted = millis * 8;
        assert!((first..first + samples.len() as u64 / 2).contains(&wanted));
        assert_eq!(
            samples,
            pcm[first as usize * 2..][..samples.len()],
            "{millis} ms"
        );
    }

    let table = &plan.preamble()[46..];
    let (points, rest) = table.as_chunks::<18>();
    assert!(rest.is_empty());
    assert_eq!(points.len(), 6);
    for (index, point) in points.iter().enumerate() {
        let sample = u64::from_be_bytes(point[..8].try_into().unwrap());
        let offset = u64::from_be_bytes(point[8..16].try_into().unwrap()) as usize;
        assert_eq!(sample, 40_000 * index as u64);
        let frame = &stored[plan.preamble().len() + offset..];
        let header = FrameHeader::parse(frame, &info).unwrap().unwrap();
        assert_eq!(header.position, Position::Frame(sample as u32 / 1000));
    }
}

#[test]
fn stored_digest_proves_the_received_audio_is_unchanged() {
    let tone = tone();
    let imported = import(&tone).unwrap();
    assert_eq!(
        imported.received,
        FileDigest {
            sha256: Sha256::digest(&tone).into(),
            bytes: tone.len() as u64
        }
    );
    let plan = &imported.storage;
    assert_eq!(plan.source_audio().end, tone.len() as u64);
    let audio = &tone[plan.source_audio().start as usize..];
    let stored = [plan.preamble(), audio].concat();
    let mut digest = plan.stored_digest();
    for chunk in audio.chunks(4096) {
        digest.push(chunk).unwrap();
    }
    let stored_digest = digest.finish().unwrap();
    assert_eq!(
        stored_digest,
        FileDigest {
            sha256: Sha256::digest(&stored).into(),
            bytes: stored.len() as u64
        }
    );
    assert_ne!(stored_digest.sha256, imported.received.sha256);

    let again = import(&stored).unwrap();
    assert_eq!(again.audio, imported.audio);
    assert_eq!(again.received, stored_digest);
    assert_eq!(again.storage.preamble(), plan.preamble());
    let mut legacy = FlacStream::default();
    legacy.push(&stored).unwrap();
    assert_eq!(legacy.finish_at_eof(), Ok(()));

    let mut changed = audio.to_vec();
    changed[100] ^= 1;
    for wrong in [&changed[..], &audio[..audio.len() - 1]] {
        let mut digest = plan.stored_digest();
        digest.push(wrong).unwrap();
        assert_eq!(digest.finish(), Err(ImportError::AudioChanged));
    }
    let mut digest = plan.stored_digest();
    digest.push(audio).unwrap();
    assert_eq!(digest.push(&[0]), Err(ImportError::AudioChanged));
}

#[test]
fn streamed_seek_ignores_source_offsets_at_every_input_split() {
    const STREAMINFO: &[u8] = b"fLaC\x00\x00\x00\x22\x09\xc4\x09\xc4\x00\x00\x0e\x00\x00\x0e\
        \x00\x3e\x80\xf0\x00\x00\x2e\xe0\xc3\x0c\x3f\x99\xee\xbe\x77\xa5\x0c\xbd\x1e\xf6\xef\x15\xa3\x4b";
    const AUDIO: &[u8] = b"\xff\xf8\x7c\x08\x00\x09\xc3\x01\x42\x00\x00\x00\xd0\xe9\
        \xff\xf8\x7c\x08\x01\x09\xc3\x01\x54\x00\x00\x00\xf8\xe9\
        \xff\xf8\x7c\x08\x02\x09\xc3\x01\x6e\x00\x00\x00\x80\xe9\
        \xff\xf8\x7c\x08\x03\x09\xc3\x01\x78\x00\x00\x00\xa8\xe9\
        \xff\xf8\x7c\x08\x04\x07\xcf\x01\xca\x00\x00\x00\x1e\x21";
    let mut input = STREAMINFO.to_vec();
    input.extend_from_slice(&[0x83, 0, 0, 36]);
    for (sample, offset) in [(0_u64, 0_u64), (5000, 14)] {
        input.extend_from_slice(&sample.to_be_bytes());
        input.extend_from_slice(&offset.to_be_bytes());
        input.extend_from_slice(&2500_u16.to_be_bytes());
    }
    input.extend_from_slice(AUDIO);
    let audio_start = (input.len() - AUDIO.len()) as u64;
    for split in 0..=input.len() {
        let mut stream = FlacStream::new(true);
        stream.push(&input[..split]).unwrap();
        stream.push(&input[split..]).unwrap();
        let seek = stream.finish_with_index().unwrap().unwrap();
        assert_eq!(
            seek.plaintext_range(4999..5001),
            Some(audio_start..audio_start + 56)
        );
        assert_eq!(
            seek.plaintext_range(5000..10_000),
            Some(audio_start + 28..audio_start + 56)
        );
        assert_eq!(
            seek.plaintext_range(11_999..u64::MAX),
            Some(audio_start + 56..input.len() as u64)
        );
        assert_eq!(seek.plaintext_range(12_000..12_001), None);
    }

    let mut lfe = STREAMINFO.to_vec();
    let comment = writer::comment("", &["waveformatextensible_channel_mask=0X0008"]);
    lfe.extend_from_slice(&[0x84, 0, 0, comment.1.len() as u8]);
    lfe.extend_from_slice(&comment.1);
    lfe.extend_from_slice(AUDIO);
    let imported = import(&lfe).unwrap();
    assert_eq!(imported.audio.channel_mask, 8);
    let stored = imported.storage.preamble();
    let expected = writer::comment("NNTune", &["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x8"]).1;
    assert_eq!(&stored[46..46 + expected.len()], expected.as_slice());
    let (points, _) = stored[50 + expected.len()..].as_chunks::<18>();
    let offsets: Vec<u64> = points
        .iter()
        .map(|p| u64::from_be_bytes(p[8..16].try_into().unwrap()))
        .collect();
    assert_eq!(offsets, [0, 28, 56]);
}

/// Seconds of notes that change every second, so chroma changes too.
#[cfg(feature = "fingerprint")]
fn notes(rate: u32, seconds: u32, seed: u32) -> Vec<i32> {
    (0..rate * seconds)
        .map(|i| {
            let note = (i / rate).wrapping_add(seed).wrapping_mul(2_654_435_761) >> 27;
            let hz = 220.0 * 2_f64.powf(f64::from(note) / 12.0);
            let phase = std::f64::consts::TAU * hz * f64::from(i) / f64::from(rate);
            (8000.0 * phase.sin()) as i32
        })
        .collect()
}

#[cfg(feature = "fingerprint")]
#[test]
fn fingerprints_the_verified_samples_as_versioned_evidence() {
    let pcm = decode(&tone()).repeat(4);
    let long = writer::encode(&STEREO_16, &pcm, &[]);
    let fingerprint = import(&long).unwrap().fingerprint.unwrap();
    assert_eq!(fingerprint.version(), "rusty-chromaprint-test2/1");
    // Pins the bytes: a dependency or setting that changes them needs a new
    // version.
    assert_eq!(
        (
            fingerprint.bytes().len(),
            hex(&Sha256::digest(fingerprint.bytes()))
        ),
        (
            148,
            "d5e2ba3515f4ef1050520c78b80b99b865ed662a418933b55d59928264222388".into()
        )
    );

    // Low bits that the shift to 16 bits drops: other exact audio, the same
    // fingerprint. A fingerprint is evidence, never identity.
    let wide = Format {
        bits_per_sample: 24,
        ..STEREO_16
    };
    let widened: Vec<i32> = pcm.iter().map(|sample| sample << 8).collect();
    let mut low_bits = widened.clone();
    low_bits[pcm.len() / 2] |= 0x7f;
    let widened = import(&writer::encode(&wide, &widened, &[])).unwrap();
    let low_bits = import(&writer::encode(&wide, &low_bits, &[])).unwrap();
    assert_ne!(widened.audio, low_bits.audio);
    let reblocked = Format {
        block: 1152,
        ..STEREO_16
    };
    let reblocked = import(&writer::encode(&reblocked, &pcm, &[])).unwrap();
    for imported in [widened, low_bits, reblocked] {
        assert_eq!(imported.fingerprint.as_ref(), Ok(&fingerprint));
    }
    for chunk in [1, 4093] {
        let mut importer = FlacImporter::new();
        for piece in long.chunks(chunk) {
            importer.push(piece).unwrap();
        }
        assert_eq!(
            importer.finish().unwrap().fingerprint,
            Ok(fingerprint.clone())
        );
    }
}

#[cfg(feature = "fingerprint")]
#[test]
fn fingerprints_only_the_first_two_minutes() {
    let mono = Format {
        sample_rate: 11_025,
        channels: 1,
        bits_per_sample: 16,
        block: 4096,
    };
    let rate = mono.sample_rate;
    let music = notes(rate, 125, 1);
    let tail = [&music[..120 * rate as usize], &notes(rate, 5, 2)].concat();
    let other = notes(rate, 125, 2);
    let [music, tail, other] =
        [music, tail, other].map(|pcm| import(&writer::encode(&mono, &pcm, &[])).unwrap());
    assert!(music.fingerprint.is_ok());
    assert_ne!(music.audio, tail.audio);
    assert_eq!(music.fingerprint, tail.fingerprint);
    assert_ne!(music.fingerprint, other.fingerprint);
}

#[cfg(feature = "fingerprint")]
#[test]
fn describes_audio_chromaprint_cannot_with_band_levels() {
    let tone = tone();
    let pcm = decode(&tone);
    let levels = import(&tone).unwrap().fingerprint.unwrap();
    assert_eq!(levels.version(), "nntune-band-levels/1");
    // Pins the bytes: a change to the method needs a new version.
    assert_eq!(
        (levels.bytes().len(), hex(&Sha256::digest(levels.bytes()))),
        (
            490,
            "9a43c7391127b3af913ccf4a01f76b0c6a1846a3ef43289d6accfa9cd98eac67".into()
        )
    );
    let wide = Format {
        bits_per_sample: 24,
        ..STEREO_16
    };
    let widened: Vec<i32> = pcm.iter().map(|sample| sample << 8).collect();
    let reblocked = Format {
        block: 1152,
        ..STEREO_16
    };
    for flac in [
        writer::encode(&wide, &widened, &[]),
        writer::encode(&reblocked, &pcm, &[]),
    ] {
        assert_eq!(import(&flac).unwrap().fingerprint.as_ref(), Ok(&levels));
    }
    for chunk in [1, 4093] {
        let mut importer = FlacImporter::new();
        for piece in tone.chunks(chunk) {
            importer.push(piece).unwrap();
        }
        assert_eq!(importer.finish().unwrap().fingerprint, Ok(levels.clone()));
    }

    // Other music of the same length gives other levels, and silence reads
    // as the floor in every band.
    let at = |rate: u32, frames: u32, seed| {
        let mono = Format {
            sample_rate: rate,
            channels: 1,
            bits_per_sample: 16,
            block: 4096,
        };
        let pcm = &notes(rate, frames.div_ceil(rate), seed)[..frames as usize];
        import(&writer::encode(&mono, pcm, &[]))
            .unwrap()
            .fingerprint
    };
    assert_ne!(at(44_100, 88_200, 1), at(44_100, 88_200, 2));
    let silence = import(&writer::encode(&STEREO_16, &[0; 2 * 44_100], &[])).unwrap();
    assert_eq!(silence.fingerprint.unwrap().bytes(), [0; 19 * 14]);

    // A window is `sample_rate / 10` frames and the hop half that, both rounded
    // down, so one whole window can be under 100 ms: 17 frames (96 ms) at
    // 177 Hz. 177 Hz is the lowest rate with a whole band below Nyquist. Each
    // whole window adds exactly 14 bytes.
    for (rate, frames, bytes) in [
        (177, 16, Err(NoFingerprint::TooShort)),
        (177, 17, Ok(14)),
        (177, 24, Ok(14)),
        (177, 25, Ok(28)),
        (11_025, 1101, Err(NoFingerprint::TooShort)),
        (11_025, 1102, Ok(14)),
        (11_025, 1652, Ok(14)),
        (11_025, 1653, Ok(28)),
        (44_100, 4409, Err(NoFingerprint::TooShort)),
        (44_100, 4410, Ok(14)),
        (44_100, 6614, Ok(14)),
        (44_100, 6615, Ok(28)),
        (176, 17, Err(NoFingerprint::Unsupported)),
        (176, 1760, Err(NoFingerprint::Unsupported)),
    ] {
        let levels = at(rate, frames, 1).map(|levels| levels.bytes().len());
        assert_eq!(levels, bytes, "{frames} frames at {rate} Hz");
    }
    // The same edges in stereo, where each hop moves both channels.
    for (frames, bytes) in [
        (4409, Err(NoFingerprint::TooShort)),
        (4410, Ok(14)),
        (6614, Ok(14)),
        (6615, Ok(28)),
    ] {
        let clip = import(&writer::encode(&STEREO_16, &pcm[..2 * frames], &[])).unwrap();
        let levels = clip.fingerprint.map(|levels| levels.bytes().len());
        assert_eq!(levels, bytes, "{frames} stereo frames at 44100 Hz");
    }

    // Chromaprint still describes every clip it can: 2.8 s gives a word.
    let clip = &pcm.repeat(2)[..2 * 123_480];
    let clip = import(&writer::encode(&STEREO_16, clip, &[])).unwrap();
    assert_eq!(
        clip.fingerprint.unwrap().version(),
        "rusty-chromaprint-test2/1"
    );

    // Chromaprint refuses 1000 Hz. Bands above its 500 Hz Nyquist are empty.
    let low = at(1000, 10_000, 1).unwrap();
    assert_eq!(low.version(), "nntune-band-levels/1");
    assert_eq!(low.bytes().len(), 199 * 14);
    assert!(low.bytes().chunks(14).all(|window| window[6..] == [0; 8]));
}
