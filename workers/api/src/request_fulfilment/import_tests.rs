use std::io::{Cursor, ErrorKind};
use std::net::TcpListener;

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use sha2::{Digest, Sha256};

use super::import::{covers, storage, Audio, Decoded, NotCover, Picture, Scope, Storage};

/// The controls built from fixtures/cc0/player-engine-tone/tone.flac: T0 to T5
/// are six different files (tags, cover, lossless levels) of these samples;
/// T6 flips one low bit at the midpoint. Decoded independently with ffmpeg.
const TONE: [u8; 32] = hex("d51b268107984d1bccc5ed84d775fe7daeb0ec884f44195718b91c4023d27b90");
const ONE_SAMPLE_CHANGED: [u8; 32] =
    hex("5cc1dd2c9ec69ddebe47c6459e56978a92555d7bb4c6137bf82208029e5f132e");

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        _ => c - b'a' + 10,
    }
}

const fn hex(s: &str) -> [u8; 32] {
    let (s, mut out, mut i) = (s.as_bytes(), [0; 32], 0);
    while i < 32 {
        out[i] = nibble(s[2 * i]) << 4 | nibble(s[2 * i + 1]);
        i += 1;
    }
    out
}

fn tone(sha256: [u8; 32]) -> Decoded {
    Decoded {
        sha256,
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        channel_mask: None,
        samples: 79_380,
    }
}

fn library(name: &str) -> Scope {
    Scope {
        environment: "env-local".into(),
        library: name.into(),
    }
}

fn key(scope: &Scope, audio: Decoded) -> Storage {
    storage(scope, Audio::Verified(audio))
}

#[test]
fn files_that_decode_to_the_same_samples_and_format_share_one_object() {
    // T0 to T5 differ in tags, cover and compression, not in what they decode
    // to, so whichever arrives first makes the object the others share.
    let scope = library("lib-a");
    let Storage::Shared(first) = key(&scope, tone(TONE)) else {
        panic!("verified audio is stored by its identity")
    };
    assert_eq!(key(&scope, tone(TONE)), Storage::Shared(first));
}

#[test]
fn one_changed_sample_or_any_other_format_never_shares() {
    let scope = library("lib-a");
    let shared = key(&scope, tone(TONE));
    let others = [
        tone(ONE_SAMPLE_CHANGED),
        Decoded {
            sample_rate: 48_000,
            ..tone(TONE)
        },
        Decoded {
            bits_per_sample: 24,
            ..tone(TONE)
        },
        Decoded {
            channels: 1,
            ..tone(TONE)
        },
        Decoded {
            channel_mask: Some(0x3),
            ..tone(TONE)
        },
        Decoded {
            samples: 79_379,
            ..tone(TONE)
        },
    ];
    for other in others {
        assert_ne!(key(&scope, other), shared, "{other:?}");
    }
}

#[test]
fn the_same_audio_in_another_library_is_stored_apart() {
    let a = key(&library("lib-a"), tone(TONE));
    assert_ne!(key(&library("lib-b"), tone(TONE)), a);
    let other_environment = Scope {
        environment: "env-other".into(),
        library: "lib-a".into(),
    };
    assert_ne!(key(&other_environment, tone(TONE)), a);
}

#[test]
fn unverified_audio_is_kept_alone_and_invalid_audio_refused() {
    let scope = library("lib-a");
    assert_eq!(storage(&scope, Audio::Unverified), Storage::Alone);
    assert_eq!(storage(&scope, Audio::Invalid), Storage::Refused);
}

/// The approved CC0 tone: real FLAC audio to pose as a picture.
const TONE_FLAC: &[u8] = include_bytes!("../../../../fixtures/cc0/player-engine-tone/tone.flac");

fn image(format: ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let pixels = RgbImage::from_fn(width, height, |x, y| Rgb([x as u8, y as u8, (x ^ y) as u8]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(pixels)
        .write_to(&mut out, format)
        .expect("a synthetic image encodes");
    out.into_inner()
}

fn picture<'a>(picture_type: u32, mime: &'a str, data: &'a [u8]) -> Picture<'a> {
    Picture {
        picture_type,
        mime,
        data,
    }
}

fn refusals(pictures: &[Picture]) -> Vec<Option<NotCover>> {
    covers(pictures).into_iter().map(Result::err).collect()
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let body = [&kind[..], data].concat();
    let length = u32::try_from(data.len()).expect("a small chunk");
    [
        &length.to_be_bytes()[..],
        &body,
        &crc32(&body).to_be_bytes(),
    ]
    .concat()
}

/// A whole PNG whose header claims these dimensions over one zero byte of
/// image data, so only the header can be read.
fn png_claiming(width: u32, height: u32, bit_depth: u8, colour_type: u8) -> Vec<u8> {
    let header = [
        &width.to_be_bytes()[..],
        &height.to_be_bytes(),
        &[bit_depth, colour_type, 0, 0, 0],
    ]
    .concat();
    let one_zero_byte = [
        0x78, 0x01, 0x01, 0x01, 0x00, 0xfe, 0xff, 0x00, 0x00, 0x01, 0x00, 0x01,
    ];
    [
        &b"\x89PNG\r\n\x1a\n"[..],
        &chunk(b"IHDR", &header),
        &chunk(b"IDAT", &one_zero_byte),
        &chunk(b"IEND", &[]),
    ]
    .concat()
}

#[test]
fn one_image_is_one_cover_whatever_its_label_or_audio() {
    let jpeg = image(ImageFormat::Jpeg, 64, 48);
    let png = image(ImageFormat::Png, 32, 32);
    let small = image(ImageFormat::Png, 16, 9);
    // A single and an album carry the same front cover, labelled two ways,
    // over audio one sample apart. A remaster of the single's samples carries
    // audio where its cover should be.
    let single = [
        picture(3, "image/jpeg", &jpeg),
        picture(4, "image/png", &png),
    ];
    let album = [picture(3, "image/png", &jpeg), picture(0, "", &small)];
    let remaster = [picture(3, "image/jpeg", TONE_FLAC)];

    let single = covers(&single);
    let album = covers(&album);
    let front = single[0].as_ref().expect("a JPEG is a cover");
    assert_eq!(album[0].as_ref(), Ok(front));
    assert_eq!(front.content_type(), "image/jpeg");
    assert_eq!(front.bytes(), jpeg, "the received bytes, not a re-encoding");
    assert_eq!(front.sha256(), <[u8; 32]>::from(Sha256::digest(&jpeg)));
    let kinds: Vec<_> = [&single[1], &album[1]]
        .map(|cover| {
            let cover = cover.as_ref().expect("a PNG is a cover");
            (
                cover.picture_type(),
                cover.content_type(),
                cover.dimensions(),
            )
        })
        .into();
    assert_eq!(
        kinds,
        [(4, "image/png", (32, 32)), (0, "image/png", (16, 9))]
    );
    assert_eq!(refusals(&remaster), [Some(NotCover::NotImage)]);

    let scope = library("lib-a");
    let single = storage(&scope, Audio::Verified(tone(TONE)));
    let album = storage(&scope, Audio::Verified(tone(ONE_SAMPLE_CHANGED)));
    let remaster = storage(&scope, Audio::Verified(tone(TONE)));
    assert_ne!(album, single, "one cover over two stored audio objects");
    assert_eq!(remaster, single, "no cover, and still the single's audio");
}

#[test]
fn bytes_that_are_not_exactly_one_whole_image_never_become_a_cover() {
    let jpeg = image(ImageFormat::Jpeg, 64, 48);
    let png = image(ImageFormat::Png, 32, 32);
    let webp = [&b"RIFF"[..], &4_u32.to_le_bytes(), b"WEBP"].concat();
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>";
    let then_audio = |image: &[u8]| [image, TONE_FLAC].concat();
    let mut flipped = png.clone();
    flipped[png
        .windows(4)
        .position(|w| w == b"IDAT")
        .expect("image data")
        + 8] ^= 0xff;
    let not_image = NotCover::NotImage;
    let cases = [
        ("audio labelled as a JPEG", TONE_FLAC.to_vec(), not_image),
        ("a JPEG with audio after it", then_audio(&jpeg), not_image),
        ("a PNG with audio after it", then_audio(&png), not_image),
        ("markup labelled as an image", svg.to_vec(), not_image),
        ("nothing", Vec::new(), not_image),
        (
            "a JPEG without its end marker",
            jpeg[..jpeg.len() - 2].to_vec(),
            not_image,
        ),
        ("half a JPEG", jpeg[..jpeg.len() / 2].to_vec(), not_image),
        ("a JPEG cut in its header", jpeg[..3].to_vec(), not_image),
        (
            "a PNG without its end chunk",
            png[..png.len() - 12].to_vec(),
            not_image,
        ),
        ("half a PNG", png[..png.len() / 2].to_vec(), not_image),
        ("a WebP, which is not a cover format", webp, not_image),
        (
            "a PNG with a changed data byte",
            flipped,
            NotCover::Undecodable,
        ),
    ];
    for (case, bytes, refusal) in &cases {
        assert_eq!(
            refusals(&[picture(3, "image/jpeg", bytes)]),
            [Some(*refusal)],
            "{case}"
        );
    }
}

#[test]
fn zero_oversized_or_too_large_images_are_refused_before_they_decode() {
    let cases = [
        ("no width", png_claiming(0, 10, 8, 2), NotCover::Undecodable),
        (
            "too wide",
            png_claiming(8_001, 1, 8, 2),
            NotCover::Dimensions,
        ),
        (
            "too many pixels",
            png_claiming(4_000, 4_000, 8, 2),
            NotCover::TooLarge,
        ),
        (
            "too much to decode",
            png_claiming(2_500, 2_500, 16, 6),
            NotCover::TooLarge,
        ),
    ];
    for (case, bytes, refusal) in &cases {
        assert_eq!(
            refusals(&[picture(3, "image/png", bytes)]),
            [Some(*refusal)],
            "{case}"
        );
    }
}

#[test]
fn a_picture_link_is_refused_and_never_fetched() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local listener");
    listener.set_nonblocking(true).expect("non-blocking");
    let link = format!("http://{}/cover.jpg", listener.local_addr().expect("bound"));
    let png = image(ImageFormat::Png, 8, 8);
    let pictures = [
        picture(3, "-->", link.as_bytes()),
        picture(4, "-->", &png),
        picture(5, "image/jpeg", link.as_bytes()),
    ];
    assert_eq!(
        refusals(&pictures),
        [
            Some(NotCover::Link),
            Some(NotCover::Link),
            Some(NotCover::NotImage)
        ]
    );
    let fetched = listener.accept().map(drop).map_err(|error| error.kind());
    assert_eq!(fetched, Err(ErrorKind::WouldBlock));
}

#[test]
fn each_picture_keeps_its_verdict_and_the_first_cover_of_a_type_wins() {
    let jpeg = image(ImageFormat::Jpeg, 64, 48);
    let png = image(ImageFormat::Png, 32, 32);
    let pictures = [
        picture(3, "image/jpeg", TONE_FLAC),
        picture(3, "image/jpeg", &jpeg),
        picture(3, "image/png", &png),
        picture(21, "image/png", &png),
        picture(4, "image/png", &png),
    ];
    let verdicts = covers(&pictures);
    let bytes: Vec<_> = verdicts
        .iter()
        .map(|v| v.as_ref().map(|c| c.bytes()))
        .collect();
    assert_eq!(
        bytes,
        [
            Err(&NotCover::NotImage),
            Ok(&jpeg[..]),
            Err(&NotCover::Repeated),
            Err(&NotCover::PictureType),
            Ok(&png[..]),
        ]
    );
}
